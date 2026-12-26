//! Signature detail from the owner of an already selected declaration.

use super::{CallParameters, CompletionCandidate, CompletionKind, Insertion, callable_detail};
use crate::ide::signature::with_tuple_signature;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{
    analysis::error::AnalysisError, callable::CallableSignature, db::ProjectView,
    declarations::DeclarationId, resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
};
use kagari_types::ty::{Ty, TyKind};

pub(super) fn enrich<'a>(
    view: &'a ProjectView,
    item: &mut CompletionCandidate,
    cancel: &CancellationToken,
) -> Result<Option<&'a TypedFunction>, AnalysisError> {
    if matches!(
        item.kind,
        CompletionKind::Binding | CompletionKind::Field | CompletionKind::Function
    ) {
        value_call(item);
    }
    if (item.detail.is_some() && item.kind != CompletionKind::Function)
        || !matches!(
            item.kind,
            CompletionKind::Function
                | CompletionKind::Method
                | CompletionKind::Const
                | CompletionKind::Variant
                | CompletionKind::Static
        )
    {
        return Ok(None);
    }
    let Some(DeclarationId::Definition(id)) = &item.declaration else {
        return Ok(None);
    };
    let Some(owner) = view.module_by_identity(id.module()) else {
        return Ok(None);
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
                    if matches!(item.choice, Insertion::Plain) {
                        item.choice = Insertion::Invoke(CallParameters::Positional(payload.len()));
                    }
                    item.detail = Some(callable_detail(
                        |ty| owner.declarations().display_type(ty),
                        payload.iter().map(|ty| ("", ty)),
                        result,
                    ));
                },
            )?;
        }
        return Ok(None);
    }
    let declarations = owner.signature_declarations(cancel)?;
    let signatures = owner.signatures(cancel)?;
    match declarations.definition_target(id) {
        Some(ResolvedName::Function(id)) => {
            if let Some(signature) = signatures.function(id) {
                item.choice = Insertion::Invoke(parameters(signature));
                item.detail = Some(callable_detail(
                    |ty| declarations.display_type(ty),
                    signature.parameters(),
                    signature.return_type(),
                ));
                item.ty = Some(signature.function_type());
                return Ok(Some(signature));
            }
        }
        Some(ResolvedName::Const(id)) => {
            item.ty = signatures
                .signature_facts()
                .declared_const_type(id)
                .cloned();
        }
        Some(ResolvedName::Static(id)) => {
            item.ty = signatures.statics().get(&id).cloned();
            value_call(item);
        }
        _ => {}
    }
    if item.detail.is_none() {
        item.detail = item.ty.as_ref().map(|ty| declarations.display_type(ty));
    }
    Ok(None)
}

fn value_call(item: &mut CompletionCandidate) {
    if let Some(TyKind::Function { params, .. }) = item.ty.as_ref().map(Ty::kind) {
        item.choice = Insertion::Invoke(CallParameters::Positional(params.len()));
    }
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
