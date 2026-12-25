use super::{Parameter, SignatureInfo, syntax::ActiveCall};
use crate::{
    file::{FileFacts, FileQueries},
    snapshot::SnapshotQueries,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_sema::{
    analysis::error::AnalysisError,
    callable::{AppliedCallSignature, CallableSignature},
    declarations::{Declaration, DeclarationId},
    language::semantics::callable_signature,
    resolver::resolved::ResolvedName,
    typeck::table::CallTarget,
    types::TyExt,
};
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
};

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

fn with_contract<T>(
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
    if variant.payload.is_empty() || variant.shape.labels().is_some() {
        return Ok(None);
    }
    // The checked target survives inference failure. Fill only the missing
    // arguments from its declaration, e.g. `Ok(1)` can retain `Result<i32, E>`.
    let mut result = table
        .expr_type(id)
        .filter(|ty| matches!(ty.kind(), TyKind::Enum(owner) if owner.declaration == target.enumeration))
        .unwrap_or_else(Ty::unknown);
    if result.is_unresolved() {
        let Some(owner) = catalog.enumeration(&target.enumeration) else {
            return Ok(None);
        };
        result.recover_from(&Ty::enumeration(NominalTy {
            declaration: owner.id.clone(),
            arguments: owner.generic_params.iter().map(|p| p.as_type()).collect(),
            associated_types: Default::default(),
        }));
    }
    let TyKind::Enum(owner) = result.kind() else {
        return Ok(None);
    };
    let substitution = TypeSubstitution::for_owner(&owner.declaration, &owner.arguments);
    let mut payload = Vec::with_capacity(variant.payload.len());
    for ty in &variant.payload {
        cancel.check()?;
        if !ty.contains_parameter() {
            payload.push(ty.clone());
            continue;
        }
        match substitution.apply(ty, cancel) {
            Ok(ty) => payload.push(ty),
            Err(TypeTransformError::Cancelled) => return Err(Cancelled),
            Err(TypeTransformError::InvalidContract | TypeTransformError::LimitExceeded) => {
                return Ok(None);
            }
        }
    }
    let mut contract = Contract::value(&payload, &result);
    contract.declaration = Some(&variant.declaration);
    Ok(Some(use_contract(&contract)))
}

pub(super) struct Contract<'a> {
    declaration: Option<&'a Declaration>,
    parameters: Vec<(&'a str, &'a Ty)>,
    result: &'a Ty,
}

impl<'a> Contract<'a> {
    pub(super) fn argument(&self, parameter: usize) -> Option<(Ty, Option<String>)> {
        let &(name, ty) = self.parameters.get(parameter)?;
        Some((ty.clone(), (!name.is_empty()).then(|| name.to_owned())))
    }

    fn named(declaration: &'a Declaration, signature: &'a impl CallableSignature) -> Self {
        Self {
            declaration: Some(declaration),
            parameters: signature.parameters().collect(),
            result: signature.return_type(),
        }
    }

    fn value(params: &'a [Ty], result: &'a Ty) -> Self {
        Self {
            declaration: None,
            parameters: params.iter().map(|ty| ("", ty)).collect(),
            result,
        }
    }

    fn apply(&mut self, applied: Option<&'a AppliedCallSignature>, receiver: usize) {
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
    }

    pub(super) fn render(
        &self,
        queries: &SnapshotQueries<'_>,
        active_parameter: usize,
        cancel: &CancellationToken,
    ) -> Result<SignatureInfo, AnalysisError> {
        let display = |ty: &Ty| {
            ty.display_with(&|parameter| {
                let owner = parameter.owner.authored()?.clone();
                let id = DeclarationId::GenericParameter {
                    owner,
                    position: parameter.position,
                };
                queries
                    .analysis
                    .declaration(&id)
                    .map(|declaration| declaration.name.as_str())
            })
        };
        let mut label = String::from("fn");
        if let Some(declaration) = self.declaration {
            label.push(' ');
            label.push_str(&declaration.name);
        }
        label.push('(');
        let parameters = self
            .parameters
            .iter()
            .map(|(name, ty)| {
                if !label.ends_with('(') {
                    label.push_str(", ");
                }
                let start = label.len();
                if !name.is_empty() {
                    label.push_str(name);
                    label.push_str(": ");
                }
                label.push_str(&display(ty));
                Parameter {
                    label: Span::new(start, label.len()),
                    ty: (*ty).clone(),
                }
            })
            .collect();
        label.push_str(") -> ");
        label.push_str(&display(self.result));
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
