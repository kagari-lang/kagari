//! Signature help for active value and type arguments in a retained source revision.

mod generic;
pub(super) mod semantic;
mod syntax;
#[cfg(test)]
mod tests;

use self::{semantic::Purpose, syntax::ActiveList};
use crate::{
    AnalyzerQueries,
    file::{FileQueries, SelectedBody},
    snapshot::SnapshotQueries,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_sema::{
    aggregates::{CatalogView, EnumSignature, VariantSignature},
    analysis::error::AnalysisError,
    db::ProjectView,
    declarations::{Declaration, DeclarationId},
    types::TyExt,
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::ast::visit::NodeRef;
use kagari_types::{
    names::NameNamespace,
    ty::{
        NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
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
}

// Owners must agree on more than the rendered text, including types hidden
// by redaction and the role of a dual-namespace declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Evidence {
    Call {
        parameters: Vec<Ty>,
        result: Ty,
        callable: Option<CallableReceiver>,
    },
    Generic(NameNamespace),
}

// The Fn interface describes the arguments and output, not which applied
// object was called. A logical nominal ID can map to different source files.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallableReceiver {
    applied: Ty,
    origin: Option<FileSpan>,
}

impl CallableReceiver {
    fn new(view: &ProjectView, applied: &Ty) -> Self {
        let origin = applied.nominal_identity().and_then(|(id, _)| {
            view.module_by_identity(id.module())?
                .declarations()
                .get(&DeclarationId::Definition(id.clone()))?
                .source_location()
        });
        Self {
            applied: applied.clone(),
            origin,
        }
    }
}

/// A callable or generic declaration and the active argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    /// Rendered signature, including a return type only for value calls.
    pub label: String,
    /// Declared binders or explicit value parameters, excluding an implicit receiver.
    pub parameters: Vec<Parameter>,
    /// Zero-based argument slot; only value calls can exceed the parameter list.
    pub active_parameter: usize,
    /// Attached declaration documentation, without comment markers.
    pub documentation: Option<String>,
    /// Physical declaration site when available.
    pub declaration: Option<FileSpan>,
    target: Option<DeclarationId>,
    evidence: Evidence,
}

impl SignatureInfo {
    fn new(
        queries: &SnapshotQueries<'_>,
        declaration: Option<&Declaration>,
        label: String,
        parameters: Vec<Parameter>,
        active_parameter: usize,
        evidence: Evidence,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        let documentation = match declaration {
            Some(Declaration {
                id: DeclarationId::Definition(id),
                origin,
                ..
            }) => queries
                .declaration_markdown(id.module(), *origin, cancel)?
                .filter(|text| !text.is_empty()),
            _ => None,
        };
        Ok(Self {
            label,
            parameters,
            active_parameter,
            documentation,
            declaration: declaration.and_then(Declaration::source_location),
            target: declaration.map(|site| site.id.clone()),
            evidence,
        })
    }
}

/// Returns signature help at a physical UTF-8 byte offset. An unresolved or
/// unsupported inner argument list never falls back to an enclosing one.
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
    let Some(list) = syntax::active_list(&physical.syntax(), offset, cancel)? else {
        return Ok(None);
    };
    // Trailing trivia can extend beyond the end of a recovered inline module.
    let anchor = match &list {
        ActiveList::Call(call) => call.span.start,
        ActiveList::Generic(site) => site.name.start,
    };
    let queries = view.queries();
    let Some(module) = queries.analysis_at(file, anchor) else {
        return Ok(None);
    };
    let selected = SelectedBody::at(module, anchor, cancel)?;
    let body = selected.as_ref().map(|body| body.queries(cancel));
    let signature = match list {
        ActiveList::Generic(site) => generic::at(&queries, module, body.as_ref(), site, cancel)?,
        ActiveList::Call(call) => {
            let Some(body) = body else { return Ok(None) };
            semantic::at(&body, call, Purpose::SignatureHelp, cancel, |contract| {
                contract
                    .presentation(view)
                    .render(&queries, module, call.parameter, cancel)
            })?
            .transpose()?
        }
    };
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
    let Some(call) = call else {
        return Ok(None);
    };
    let argument = semantic::at(file, call, Purpose::ArgumentContext, cancel, |contract| {
        contract.argument(call.parameter, file, offset, cancel)
    })?
    .transpose()?;
    cancel.check()?;
    Ok(argument.flatten())
}
