use super::{
    CallableReceiver, Evidence, Parameter, SignatureInfo, syntax::ActiveCall, with_tuple_signature,
};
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
    declarations::Declaration,
    language::semantics::callable_signature,
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, members::MemberQuery, table::CallTarget},
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_types::ty::{GenericParam, Ty, TyKind};
use std::collections::{HashMap, HashSet};

/// A recovery hole has no label of its own, but does not erase an outer type.
pub(in crate::ide) fn has_shape(ty: &Ty) -> bool {
    !matches!(
        ty.kind(),
        TyKind::Infer(_) | TyKind::Unknown | TyKind::Error
    )
}

pub(in crate::ide) fn display_type(
    view: &ProjectView,
    ty: &Ty,
    hidden: &HashSet<DefinitionId>,
) -> String {
    redacted(ty, hidden).display_with(&|p| binder_name(view, p).or(Some("_")))
}

/// A callable template can mention binders from both sides of a call.
fn binder_name<'a>(view: &'a ProjectView, parameter: &GenericParam) -> Option<&'a str> {
    let owner = parameter.owner.authored()?;
    view.module_by_identity(owner.module())?
        .declarations()
        .binder_name(parameter)
}

pub(super) enum Purpose {
    SignatureHelp,
    ArgumentContext,
}

pub(super) fn at<T>(
    file: &FileQueries<'_>,
    site: ActiveCall,
    purpose: Purpose,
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
            let facts = file.facts();
            if matches!(purpose, Purpose::SignatureHelp)
                && let Some((method, applied)) = facts.typed.type_table().method_template(id)
            {
                let mut contract = facts
                    .aggregates
                    .inherent_method_by_id(method)
                    .map(|method| Contract::named(&method.site, &method.function))
                    .or_else(|| trait_contract(facts, method));
                return Ok(contract.as_mut().map(|contract| {
                    contract.apply(Some(applied), 1);
                    use_contract(contract)
                }));
            }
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
            let Some(signature) = callable_signature(interface) else {
                return Ok(None);
            };
            let TyKind::Function { params, result } = signature.kind() else {
                return Ok(None);
            };
            let receiver = facts.typed.type_table().expr_type(callee);
            let mut contract = Contract::value(params, result);
            contract.fn_receiver = receiver.as_ref();
            return Ok(Some(use_contract(&contract)));
        }
        CallTarget::TraitMethod { method, .. } => trait_contract(facts, method),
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

fn trait_contract<'a>(facts: FileFacts<'a>, id: &DefinitionId) -> Option<Contract<'a>> {
    let method = facts.aggregates.trait_method(id)?;
    Some(Contract {
        fn_receiver: None,
        applied: None,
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
    fn_receiver: Option<&'a Ty>,
    constraint: Option<(&'a [NamedGenericParam], &'a GenericBounds)>,
    substitution: TypeSubstitution,
    applied: Option<(&'a [Ty], &'a Ty)>,
}

impl<'a> Contract<'a> {
    pub(super) fn argument(
        &self,
        parameter: usize,
        file: &FileQueries<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<(Ty, Option<String>)>, Cancelled> {
        let Some(&(name, original)) = self.parameters.get(parameter) else {
            return Ok(None);
        };
        let name = (!name.is_empty()).then(|| name.to_owned());
        let ty = self
            .applied
            .map(|(params, _)| &params[parameter])
            .filter(|ty| !ty.is_unresolved())
            .unwrap_or(original);
        let Some((generics, constraints)) = self
            .constraint
            .and_then(|(generics, bounds)| Some((generics, bounds.get(original)?)))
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
            let Some(owner) = file.body_owner() else {
                return Ok(None);
            };
            let catalog = file.facts().aggregates.scope(cancel)?;
            let Some(assumptions) = file.body_assumptions(owner, &catalog, cancel)? else {
                return Ok(None);
            };
            let proof = MemberQuery {
                aggregates: &catalog,
                receiver: &callable,
                assumptions: &assumptions,
                cancel,
            }
            .bounds_allow(&bounds, &substitution, None, false);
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
            fn_receiver: None,
            constraint: signature
                .bounds()
                .map(|bounds| (signature.generic_params(), bounds)),
            substitution: TypeSubstitution::default(),
            applied: None,
            parameters: signature.parameters().collect(),
            result: signature.return_type(),
        }
    }

    fn value(params: &'a [Ty], result: &'a Ty) -> Self {
        Self {
            declaration: None,
            fn_receiver: None,
            constraint: None,
            substitution: TypeSubstitution::default(),
            applied: None,
            parameters: params.iter().map(|ty| ("", ty)).collect(),
            result,
        }
    }

    fn apply(&mut self, applied: Option<&'a AppliedCallSignature>, receiver: usize) {
        let receiver = receiver.min(self.parameters.len());
        self.applied = applied
            .filter(|signature| signature.params.len() == self.parameters.len())
            .map(|signature| (&signature.params[receiver..], &signature.return_type));
        self.parameters.drain(..receiver);
        // Recovery names are internal markers. Keep the argument slot anonymous.
        for (name, _) in &mut self.parameters {
            if *name != "self" && !is_identifier(name) {
                *name = "";
            }
        }
    }

    /// Only the callable's label may fill holes from its declaration. Keep the
    /// checked application separate for argument context and caller bindings.
    pub(in crate::ide) fn presentation<'b>(&'b self, view: &'b ProjectView) -> Presentation<'b> {
        // Reserve checked caller spellings before filling holes from the callee.
        let mut caller_binders = HashMap::new();
        if let Some((params, result)) = self.applied
            && params.iter().chain([result]).any(Ty::is_unresolved)
        {
            for ty in params
                .iter()
                .chain([result])
                .filter(|ty| ty.contains_parameter())
            {
                ty.any_component(|part| {
                    if let TyKind::Parameter(p) = part.kind()
                        && let Some(name) = binder_name(view, p)
                    {
                        caller_binders.entry(name).or_insert_with(|| p.clone());
                    }
                    false
                });
            }
        }
        let mut specialized = false;
        let mut project = |declared: &Ty, checked: Option<&Ty>| {
            let Some(checked) = checked else {
                return declared.clone();
            };
            let mut ty = checked.clone();
            if ty.is_unresolved() {
                ty.recover_from(declared);
            }
            specialized |= ty != *declared;
            ty
        };
        let parameters = self
            .parameters
            .iter()
            .enumerate()
            .map(|(index, &(name, ty))| {
                (
                    name,
                    project(ty, self.applied.map(|(params, _)| &params[index])),
                )
            })
            .collect();
        let result = project(self.result, self.applied.map(|(_, result)| result));
        Presentation {
            declaration: self.declaration,
            fn_receiver: self.fn_receiver,
            parameters,
            result,
            caller_binders,
            specialized,
        }
    }
}

pub(in crate::ide) struct Presentation<'a> {
    declaration: Option<&'a Declaration>,
    parameters: Vec<(&'a str, Ty)>,
    result: Ty,
    fn_receiver: Option<&'a Ty>,
    caller_binders: HashMap<&'a str, GenericParam>,
    pub(in crate::ide) specialized: bool,
}

impl Presentation<'_> {
    pub(in crate::ide) fn types(&self) -> impl Iterator<Item = &Ty> {
        self.parameters
            .iter()
            .map(|(_, ty)| ty)
            .chain([&self.result])
    }

    pub(in crate::ide) fn label(
        &self,
        view: &ProjectView,
        hidden: &HashSet<DefinitionId>,
    ) -> String {
        self.format_label(view, hidden, |_| {})
    }

    fn format_label(
        &self,
        view: &ProjectView,
        hidden: &HashSet<DefinitionId>,
        mut record: impl FnMut(Span),
    ) -> String {
        let display = |ty: &Ty| {
            redacted(ty, hidden).display_with(&|p| {
                binder_name(view, p)
                    .filter(|name| {
                        self.caller_binders
                            .get(name)
                            .is_none_or(|caller| caller == p)
                    })
                    .or(Some("_"))
            })
        };
        let mut label = String::from("fn");
        if let Some(declaration) = self.declaration {
            label.push(' ');
            label.push_str(&declaration.name);
        }
        label.push('(');
        for (index, (name, ty)) in self.parameters.iter().enumerate() {
            if index > 0 {
                label.push_str(", ");
            }
            let start = label.len();
            if !name.is_empty() {
                label.push_str(name);
                label.push_str(": ");
            }
            label.push_str(&display(ty));
            record(Span::new(start, label.len()));
        }
        label.push_str(") -> ");
        label.push_str(&display(&self.result));
        label
    }

    pub(super) fn render(
        self,
        queries: &SnapshotQueries<'_>,
        module: ModuleView<'_>,
        active_parameter: usize,
        cancel: &CancellationToken,
    ) -> Result<SignatureInfo, AnalysisError> {
        let mut parameters = Vec::with_capacity(self.parameters.len());
        let hidden = hidden_types(module, self.types(), cancel)?;
        let label = self.format_label(queries.analysis, &hidden, |label| {
            parameters.push(Parameter { label });
        });
        SignatureInfo::new(
            queries,
            self.declaration,
            label,
            parameters,
            active_parameter,
            Evidence::Call {
                parameters: self.parameters.into_iter().map(|(_, ty)| ty).collect(),
                result: self.result,
                callable: self
                    .fn_receiver
                    .map(|ty| CallableReceiver::new(queries.analysis, ty)),
            },
            cancel,
        )
    }
}
