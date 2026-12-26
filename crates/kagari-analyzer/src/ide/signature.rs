//! Signature help for an active call in a retained source revision.

pub(super) mod semantic;
mod syntax;
#[cfg(test)]
mod tests;

use self::semantic::Purpose;
use crate::{
    AnalyzerQueries,
    file::{FileQueries, SelectedBody},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_sema::{
    aggregates::{CatalogView, EnumSignature, VariantSignature},
    analysis::error::AnalysisError,
    db::ProjectView,
    types::TyExt,
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::ast::visit::NodeRef;
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
};

/// Only nonempty positional variants accept call syntax.
pub(crate) fn tuple_payload(variant: &VariantSignature) -> Option<&[Ty]> {
    (!variant.payload.is_empty() && variant.shape.labels().is_none()).then_some(&variant.payload)
}

/// Project the same positional constructor for an applied completion or call.
/// With no application, borrow the declaration's payload directly.
pub(crate) fn with_tuple_signature<T>(
    catalog: &CatalogView<'_>,
    variant: &VariantSignature,
    application: Option<Ty>,
    cancel: &CancellationToken,
    use_signature: impl FnOnce(&[Ty], &Ty) -> T,
) -> Result<Option<T>, Cancelled> {
    let Some(declared) = tuple_payload(variant) else {
        return Ok(None);
    };
    let Some(mut result) = application.filter(
        |ty| matches!(ty.kind(), TyKind::Enum(owner) if owner.declaration == variant.owner),
    ) else {
        return Ok(catalog
            .enumeration(&variant.owner)
            .map(|owner| use_signature(declared, &enum_template(owner))));
    };
    // Fill only unknown arguments. Ok(1) can still retain Result<i32, E>.
    if result.is_unresolved() {
        let Some(owner) = catalog.enumeration(&variant.owner) else {
            return Ok(None);
        };
        result.recover_from(&enum_template(owner));
    }
    let TyKind::Enum(owner) = result.kind() else {
        return Ok(None);
    };
    if owner.arguments.is_empty() {
        return Ok(Some(use_signature(declared, &result)));
    }
    let substitution = TypeSubstitution::for_owner(&owner.declaration, &owner.arguments);
    let mut payload = Vec::with_capacity(declared.len());
    for ty in declared {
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
    Ok(Some(use_signature(&payload, &result)))
}

fn enum_template(owner: &EnumSignature) -> Ty {
    Ty::enumeration(NominalTy {
        declaration: owner.id.clone(),
        arguments: owner.generic_params.iter().map(|p| p.as_type()).collect(),
        associated_types: Default::default(),
    })
}

/// A parameter's byte range within the rendered signature label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    /// UTF-8 byte range, not source coordinates.
    pub label: Span,
    ty: Ty,
}

/// A callable or unambiguous declaration template and the active argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    /// Signature as shown to the editor, including the return type.
    pub label: String,
    /// Explicit parameters in call order, excluding an implicit method receiver.
    pub parameters: Vec<Parameter>,
    /// Zero-based argument slot; can exceed the parameter list in erroneous source.
    pub active_parameter: usize,
    /// Attached declaration documentation, without comment markers.
    pub documentation: Option<String>,
    /// Physical declaration site when the callable has one.
    pub declaration: Option<FileSpan>,
    result: Ty,
}

/// Returns signature help at a physical UTF-8 byte offset. The innermost active
/// call wins even when its closing delimiter or arguments have not been written.
/// An unresolved callee does not fall back to an enclosing call.
pub fn signature_help_at(
    view: &ProjectView,
    file: FileId,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<SignatureInfo>, AnalysisError> {
    cancel.check()?;
    let Some(physical) = view.module(file) else {
        return Ok(None);
    };
    let Some(call) = syntax::active_call(&physical.syntax(), offset, cancel)? else {
        return Ok(None);
    };
    // Trailing trivia can extend beyond the end of a recovered inline module.
    let queries = view.queries();
    let Some(module) = queries.analysis_at(file, call.span.start) else {
        return Ok(None);
    };
    let Some(body) = SelectedBody::at(module, call.span.start, cancel)? else {
        return Ok(None);
    };
    let signature = semantic::at(
        &body.queries(cancel),
        call,
        Purpose::SignatureHelp,
        cancel,
        |contract| {
            contract
                .presentation(view)
                .render(&queries, module, call.parameter, cancel)
        },
    )?
    .transpose()?;
    cancel.check()?;
    Ok(signature)
}

/// Projects the active parameter's type and optional authored name from the
/// selected body, without rendering a label or loading documentation.
pub(crate) fn argument_at(
    file: &FileQueries<'_>,
    expression: NodeRef<'_>,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<(Ty, Option<String>)>, AnalysisError> {
    let call = syntax::call_at(expression, offset);
    cancel.check()?;
    let Some((_, call)) = call else {
        return Ok(None);
    };
    let argument = semantic::at(file, call, Purpose::ArgumentContext, cancel, |contract| {
        contract.argument(call.parameter, file, offset, cancel)
    })?
    .transpose()?;
    cancel.check()?;
    Ok(argument.flatten())
}
