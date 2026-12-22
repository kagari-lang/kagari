//! Collect checked unit facts without changing the reload comparison roots.

use super::{FactKind, SourceBody, SourceBodyKind, SourceEvidence, TokenRange, builder, facts};
use crate::source::provenance::visit_derived;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_hir::hir::{
    ids::{BodyOwner, FunctionId, HirOwner},
    item::{Item, function::FunctionKind},
};
use kagari_sema::{
    CheckedAnalysis,
    aggregates::{CatalogView, implementations::ImplementationSignature},
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_types::ty::{Ty, TyKind};
use std::slice;

// Named locals belong to the implementation of their lexical owner. A local
// generic inside an ordinary helper is specialized only when linking that helper.
fn template(
    module: &CheckedAnalysis,
    mut id: FunctionId,
    cancel: &CancellationToken,
) -> Result<bool, DefinitionReferenceError> {
    let headers = &module.lowered.module.headers;
    loop {
        check_cancel(cancel)?;
        match headers.functions[id.index()].kind {
            FunctionKind::Local { block } => {
                let HirOwner::Body(BodyOwner::Function(parent)) = block.owner() else {
                    return Ok(false);
                };
                id = parent;
            }
            FunctionKind::TraitMethod(_) => return Ok(true),
            FunctionKind::User | FunctionKind::ImplMethod(_) => {
                let signature = module
                    .typed
                    .signatures()
                    .function(id)
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                return Ok(!signature.generic_params.is_empty());
            }
        }
    }
}

/// Collect template bodies and ordinary implementation references separately.
/// Authored bodies use non-trivia token coordinates. Only authored templates
/// keep spelling. A derived method has no body tokens in either section.
pub(in crate::source) fn collect(
    module: &CheckedAnalysis,
    cancel: &CancellationToken,
) -> Result<(SourceEvidence, SourceEvidence), DefinitionReferenceError> {
    let hir = &module.lowered.module;
    let mut templates = SourceEvidence::default();
    let mut ordinary = SourceEvidence::default();
    let mut record = |body, is_template| {
        if is_template {
            templates.bodies.push(body);
        } else {
            ordinary.bodies.push(body);
        }
    };
    for signature in module.typed.signatures().functions() {
        check_cancel(cancel)?;
        if signature.implementation != FunctionImplementation::Script {
            continue;
        }
        let id = signature.id;
        let owner = BodyOwner::Function(id);
        let name = ResolvedName::Function(id);
        let span = hir
            .get_item_site(Item::Function(id))
            .ok_or(DefinitionReferenceError::InvalidContract)?
            .full;
        let kind = if hir.headers.functions[id.index()].is_async {
            SourceBodyKind::AsyncFunction
        } else {
            SourceBodyKind::Function
        };
        let is_template = template(module, id, cancel)?;
        let mut body = builder(module, owner, name, kind, span, is_template, cancel)?;
        facts::collect(module, slice::from_mut(&mut body), cancel)?;
        record(body.body, is_template);
    }
    visit_derived(module, cancel, |catalog, implementation, _| {
        let is_template = !implementation.generic_params.is_empty();
        for (slot, target) in &implementation.methods {
            let mut body = SourceBody::empty(target.clone(), SourceBodyKind::Function);
            derived_facts(&mut body, catalog, implementation, slot, cancel)?;
            record(body, is_template);
        }
        Ok(())
    })?;
    templates.canonical_order(cancel)?;
    ordinary.canonical_order(cancel)?;
    Ok((templates, ordinary))
}

/// Retain the checked slot and the direct operands in declaration order.
/// Concrete dispatch belongs to specialization. These references have no
/// authored body tokens, so their ranges stay empty across source edits.
fn derived_facts(
    body: &mut SourceBody,
    catalog: &CatalogView<'_>,
    implementation: &ImplementationSignature,
    slot: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let site = TokenRange::default();
    body.fact(
        site,
        FactKind::Protocol,
        vec![slot.clone()],
        vec![
            implementation.for_type.clone(),
            Ty::interface(implementation.trait_type.clone()),
        ],
        cancel,
    )?;
    let bind = |parameters: &[NamedGenericParam], arguments: &[Ty]| -> TypeSubstitution {
        parameters
            .iter()
            .map(NamedGenericParam::identity)
            .zip(arguments.iter().cloned())
            .collect()
    };
    let invalid = DefinitionReferenceError::InvalidContract;
    match implementation.for_type.kind() {
        TyKind::Struct(receiver) | TyKind::ValueStruct(receiver) => {
            let item = catalog.structure(&receiver.declaration).ok_or(invalid)?;
            let substitution = bind(&item.generic_params, &receiver.arguments);
            for field in &item.fields {
                body.fact(
                    site,
                    FactKind::Member,
                    vec![field.id.clone()],
                    vec![field.ty.substitute(&substitution)],
                    cancel,
                )?;
            }
        }
        TyKind::Enum(receiver) => {
            let item = catalog.enumeration(&receiver.declaration).ok_or(invalid)?;
            let substitution = bind(&item.generic_params, &receiver.arguments);
            for variant in &item.variants {
                body.fact(
                    site,
                    FactKind::Member,
                    vec![variant.id.clone()],
                    vec![],
                    cancel,
                )?;
                for ty in &variant.payload {
                    body.fact(
                        site,
                        FactKind::Type,
                        vec![],
                        vec![ty.substitute(&substitution)],
                        cancel,
                    )?;
                }
            }
        }
        _ => return Err(invalid),
    }
    Ok(())
}
