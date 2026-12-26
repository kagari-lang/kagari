//! Signature detail from the owner of an already selected declaration.

use super::{CallParameters, CompletionCandidate, CompletionKind, callable_detail};
use crate::ide::signature::with_tuple_signature;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_sema::{
    analysis::error::AnalysisError,
    callable::CallableSignature,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
};
use kagari_types::ty::{Ty, TyKind};

pub(super) fn enrich(
    view: &ProjectView,
    item: &mut CompletionCandidate,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    if matches!(
        item.kind,
        CompletionKind::Binding | CompletionKind::Function
    ) && let Some(TyKind::Function { params, .. }) = item.ty.as_ref().map(Ty::kind)
    {
        item.parameters = Some(CallParameters::Positional(params.len()));
    }
    if item.detail.is_some()
        || !matches!(
            item.kind,
            CompletionKind::Function
                | CompletionKind::Method
                | CompletionKind::Const
                | CompletionKind::Variant
                | CompletionKind::Static
        )
    {
        return Ok(());
    }
    let Some(DeclarationId::Definition(id)) = &item.declaration else {
        return Ok(());
    };
    let Some(owner) = view.module_by_identity(id.module()) else {
        return Ok(());
    };
    if item.kind == CompletionKind::Variant {
        let catalog = view.aggregates(cancel)?.scope(cancel)?;
        if let Some(variant) = catalog.variant(id) {
            with_tuple_signature(
                &catalog,
                variant,
                item.ty.clone(),
                cancel,
                |payload, result| {
                    item.parameters = Some(CallParameters::Positional(payload.len()));
                    item.detail = Some(callable_detail(
                        |ty| owner.declarations().display_type(ty),
                        payload.iter().map(|ty| ("", ty)),
                        result,
                    ));
                },
            )?;
        }
        return Ok(());
    }
    let declarations = owner.signature_declarations(cancel)?;
    let signatures = owner.signatures(cancel)?;
    match declarations.definition_target(id) {
        Some(ResolvedName::Function(id)) => {
            if let Some(signature) = signatures.function(id) {
                item.parameters = Some(parameters(signature));
                item.detail = Some(callable_detail(
                    |ty| declarations.display_type(ty),
                    signature.parameters(),
                    signature.return_type(),
                ));
                item.ty = Some(Ty::new(TyKind::Function {
                    params: signature
                        .params
                        .iter()
                        .map(|parameter| parameter.ty.clone())
                        .collect(),
                    result: Box::new(signature.return_type.clone()),
                }));
            }
        }
        Some(ResolvedName::Const(id)) => {
            item.ty = signatures
                .signature_facts()
                .declared_const_type(id)
                .cloned();
        }
        Some(ResolvedName::Static(id)) => item.ty = signatures.statics().get(&id).cloned(),
        _ => {}
    }
    if item.detail.is_none() {
        item.detail = item.ty.as_ref().map(|ty| declarations.display_type(ty));
    }
    Ok(())
}

pub(super) fn parameters(signature: &TypedFunction) -> CallParameters {
    CallParameters::Named(
        signature
            .params
            .iter()
            .map(|parameter| parameter.name.clone())
            .collect(),
    )
}

pub(super) fn function<'a>(
    owner: ModuleView<'a>,
    id: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<&'a TypedFunction>, AnalysisError> {
    let Some(ResolvedName::Function(slot)) =
        owner.signature_declarations(cancel)?.definition_target(id)
    else {
        return Ok(None);
    };
    Ok(owner.signatures(cancel)?.function(slot))
}
