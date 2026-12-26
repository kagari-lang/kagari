use super::{Parameter, SignatureInfo, syntax::ActiveCall, with_tuple_signature};
use crate::{
    file::{FileFacts, FileQueries},
    ide::visibility::{hidden_types, redacted},
    snapshot::SnapshotQueries,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::is_identifier,
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchError,
    analysis::error::AnalysisError,
    callable::{AppliedCallSignature, CallableSignature},
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId},
    language::semantics::callable_signature,
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, members::MemberQuery, table::CallTarget},
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_types::ty::{Ty, TyKind};
use std::{collections::HashSet, iter};

pub(super) fn at<T>(
    file: &FileQueries<'_>,
    site: ActiveCall,
    cancel: &CancellationToken,
    use_contract: impl FnOnce(&Contract<'_>) -> T,
) -> Result<Option<T>, Cancelled> {
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let module = &file.facts().lowered.module;
    for (id, span) in module.nodes.body_expression_sites(owner) {
        cancel.check()?;
        // A cursor in trailing trivia can be outside the lowered span. Match
        // the chosen syntax node, not just the smallest HIR span at the cursor.
        if span == site.span
            && let ExprKind::Call { callee, .. } = module.expr(id).kind
        {
            return with_contract(file, id, callee, cancel, use_contract);
        }
    }
    Ok(None)
}

/// Project an ordinary call at a checked HIR site, with the actual callee
/// of that call (needed to distinguish Fn dispatch from a method call).
pub(in crate::ide) fn with_contract<T>(
    file: &FileQueries<'_>,
    id: ExprId,
    callee: ExprId,
    cancel: &CancellationToken,
    use_contract: impl FnOnce(&Contract<'_>) -> T,
) -> Result<Option<T>, Cancelled> {
    let facts = file.facts();
    let Some(call) = facts.typed.type_table().call_resolution(id) else {
        return with_variant(facts, id, cancel, use_contract);
    };
    let receiver = usize::from(call.receiver.is_some());
    let applied = call.signature.as_ref();
    let mut contract = match &call.target {
        CallTarget::Function(id) => facts
            .declarations
            .target(ResolvedName::Function(*id))
            .zip(facts.typed.signatures().function(*id))
            .map(|(declaration, signature)| Contract::named(declaration, signature)),
        CallTarget::SourceFunction(id) => file
            .source_function(id)
            .map(|function| Contract::named(function.site, function.signature)),
        CallTarget::TraitMethod { interface, .. } if call.receiver == Some(callee) => {
            // `value(a, b)` through the Fn protocol is not `value.call((a, b))`.
            // Use the checker-owned unpacking rather than showing a tuple slot.
            let signature = callable_signature(interface);
            let contract = signature.as_ref().and_then(|ty| match ty.kind() {
                TyKind::Function { params, result } => Some(Contract::value(params, result)),
                _ => None,
            });
            return Ok(contract.as_ref().map(use_contract));
        }
        CallTarget::TraitMethod { method, .. } => {
            facts
                .aggregates
                .trait_method(method)
                .map(|method| Contract {
                    declared: Vec::new(),
                    substitution: TypeSubstitution::default(),
                    constraint: Some((&method.generic_params, &method.bounds)),
                    declaration: Some(&method.declaration),
                    parameters: method
                        .params
                        .iter()
                        .map(|p| (p.name.as_str(), &p.ty))
                        .collect(),
                    result: &method.return_type,
                })
        }
        CallTarget::Value => {
            let contract = applied.map(|signature| {
                let mut contract = Contract::value(&signature.params, &signature.return_type);
                contract.declaration = facts
                    .names
                    .expr_resolution(callee)
                    .and_then(|name| facts.declarations.target(name));
                contract
            });
            return Ok(contract.as_ref().map(use_contract));
        }
        CallTarget::TerminatingCallee => None,
    };
    Ok(contract.as_mut().map(|contract| {
        if let Some((generics, _)) = contract.constraint {
            contract.substitution = generics
                .iter()
                .cloned()
                .zip(call.type_arguments.iter().cloned())
                .collect();
            if let CallTarget::TraitMethod { interface, .. } = &call.target
                && let Some(owner) = facts.aggregates.trait_(&interface.declaration)
            {
                for (param, ty) in owner.generic_params.iter().zip(&interface.arguments) {
                    contract.substitution.insert(param.clone(), ty.clone());
                }
            }
        }
        contract.apply(applied, receiver);
        use_contract(contract)
    }))
}

fn with_variant<T>(
    facts: FileFacts<'_>,
    id: ExprId,
    cancel: &CancellationToken,
    use_contract: impl FnOnce(&Contract<'_>) -> T,
) -> Result<Option<T>, Cancelled> {
    let table = facts.typed.type_table();
    let Some(target) = table.enum_constructor(id) else {
        return Ok(None);
    };
    let catalog = facts.aggregates.scope(cancel)?;
    let Some(variant) = target.variant.as_ref().and_then(|id| catalog.variant(id)) else {
        return Ok(None);
    };
    with_tuple_signature(
        &catalog,
        variant,
        table.expr_type(id),
        cancel,
        |payload, result| {
            let mut contract = Contract::value(payload, result);
            contract.declaration = Some(&variant.declaration);
            use_contract(&contract)
        },
    )
}

pub(in crate::ide) struct Contract<'a> {
    pub(in crate::ide) declaration: Option<&'a Declaration>,
    pub(in crate::ide) parameters: Vec<(&'a str, &'a Ty)>,
    result: &'a Ty,
    constraint: Option<(&'a [NamedGenericParam], &'a GenericBounds)>,
    substitution: TypeSubstitution,
    declared: Vec<&'a Ty>,
}

impl<'a> Contract<'a> {
    pub(super) fn argument(
        &self,
        parameter: usize,
        file: &FileQueries<'_>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<(Ty, Option<String>)>, Cancelled> {
        let Some(&(name, ty)) = self.parameters.get(parameter) else {
            return Ok(None);
        };
        let name = (!name.is_empty()).then(|| name.to_owned());
        let Some((generics, original, constraints)) =
            self.constraint.and_then(|(generics, bounds)| {
                let original = *self.declared.get(parameter)?;
                Some((generics, original, bounds.get(original)?))
            })
        else {
            return Ok(Some((ty.clone(), name)));
        };
        let Some((index, template)) = constraints
            .iter()
            .enumerate()
            .find_map(|(index, bound)| callable_signature(bound).map(|ty| (index, ty)))
        else {
            return Ok(Some((ty.clone(), name)));
        };
        let callable = template.argument_context(&self.substitution, generics);
        if constraints.len() > 1 {
            // Fn supplies a shape, not evidence for the parameter's remaining
            // obligations. Test the proposed callable instead of the old argument.
            let mut remaining = constraints.clone();
            remaining.remove(index);
            let bounds = GenericBounds::from_iter([(original.clone(), remaining)]);
            let mut substitution = self.substitution.clone();
            let TyKind::Parameter(binder) = original.kind() else {
                return Ok(None);
            };
            substitution.insert(binder.clone(), callable.clone());
            let catalog = file.facts().aggregates.scope(cancel)?;
            let proof = file
                .method_bounds(&catalog, offset, cancel)
                .and_then(|assumptions| {
                    MemberQuery {
                        aggregates: &catalog,
                        receiver: &callable,
                        assumptions: &assumptions,
                        cancel,
                    }
                    .bounds_allow(&bounds, &substitution, None, false)
                });
            match proof {
                Ok(true) => {}
                Ok(false) | Err(ImplementationSearchError::LimitExceeded) => return Ok(None),
                Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
            }
        }
        Ok(Some((callable, name)))
    }

    fn named(declaration: &'a Declaration, signature: &'a impl CallableSignature) -> Self {
        Self {
            declaration: Some(declaration),
            constraint: signature
                .bounds()
                .map(|bounds| (signature.generic_params(), bounds)),
            substitution: TypeSubstitution::default(),
            declared: Vec::new(),
            parameters: signature.parameters().collect(),
            result: signature.return_type(),
        }
    }

    fn value(params: &'a [Ty], result: &'a Ty) -> Self {
        Self {
            declaration: None,
            constraint: None,
            substitution: TypeSubstitution::default(),
            declared: Vec::new(),
            parameters: params.iter().map(|ty| ("", ty)).collect(),
            result,
        }
    }

    fn apply(&mut self, applied: Option<&'a AppliedCallSignature>, receiver: usize) {
        if self
            .constraint
            .is_some_and(|(_, bounds)| !bounds.is_empty())
        {
            self.declared = self
                .parameters
                .iter()
                .skip(receiver)
                .map(|(_, ty)| *ty)
                .collect();
        }
        if let Some(applied) =
            applied.filter(|applied| applied.params.len() == self.parameters.len())
        {
            for ((_, ty), checked) in self.parameters.iter_mut().zip(&applied.params) {
                // A missing argument can leave a generic unresolved. Its authored
                // template is useful; do not replace other, checked substitutions.
                if !checked.is_unresolved() {
                    *ty = checked;
                }
            }
            if !applied.return_type.is_unresolved() {
                self.result = &applied.return_type;
            }
        }
        self.parameters.drain(..receiver.min(self.parameters.len()));
        // Recovery names are internal markers. Keep the argument slot anonymous.
        for (name, _) in &mut self.parameters {
            if *name != "self" && !is_identifier(name) {
                *name = "";
            }
        }
    }

    pub(in crate::ide) fn types(&self) -> impl Iterator<Item = &'a Ty> + '_ {
        self.parameters
            .iter()
            .map(|&(_, ty)| ty)
            .chain(iter::once(self.result))
    }

    pub(in crate::ide) fn label(
        &self,
        view: &ProjectView,
        hidden: &HashSet<DefinitionId>,
    ) -> String {
        self.format_label(view, hidden, |_, _| {})
    }

    fn format_label(
        &self,
        view: &ProjectView,
        hidden: &HashSet<DefinitionId>,
        mut record: impl FnMut(Span, &Ty),
    ) -> String {
        let display = |ty: &Ty| {
            redacted(ty, hidden).display_with(&|parameter| {
                let owner = parameter.owner.authored()?.clone();
                let id = DeclarationId::GenericParameter {
                    owner,
                    position: parameter.position,
                };
                view.declaration(&id)
                    .map(|declaration| declaration.name.as_str())
            })
        };
        let mut label = String::from("fn");
        if let Some(declaration) = self.declaration {
            label.push(' ');
            label.push_str(&declaration.name);
        }
        label.push('(');
        for (index, &(name, ty)) in self.parameters.iter().enumerate() {
            if index > 0 {
                label.push_str(", ");
            }
            let start = label.len();
            if !name.is_empty() {
                label.push_str(name);
                label.push_str(": ");
            }
            label.push_str(&display(ty));
            record(Span::new(start, label.len()), ty);
        }
        label.push_str(") -> ");
        label.push_str(&display(self.result));
        label
    }

    pub(super) fn render(
        &self,
        queries: &SnapshotQueries<'_>,
        module: ModuleView<'_>,
        active_parameter: usize,
        cancel: &CancellationToken,
    ) -> Result<SignatureInfo, AnalysisError> {
        let mut parameters = Vec::with_capacity(self.parameters.len());
        let hidden = hidden_types(module, self.types(), cancel)?;
        let label = self.format_label(queries.analysis, &hidden, |label, ty| {
            parameters.push(Parameter {
                label,
                ty: ty.clone(),
            });
        });
        let documentation = match self.declaration {
            Some(Declaration {
                id: DeclarationId::Definition(id),
                origin,
                ..
            }) => queries
                .declaration_markdown(id.module(), *origin, cancel)?
                .filter(|text| !text.is_empty()),
            _ => None,
        };
        Ok(SignatureInfo {
            label,
            parameters,
            active_parameter,
            documentation,
            declaration: self.declaration.and_then(Declaration::source_location),
            result: self.result.clone(),
        })
    }
}
