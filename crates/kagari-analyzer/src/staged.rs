//! Cursor projections that deliberately stop at declaration, signature or selected-body depth.

use crate::{
    declarations::DeclarationQueries,
    file::{SelectedBody, member_receiver_in, signature_type_at, type_at_in, type_reference_at},
    sites::SourceSites,
    snapshot::SnapshotQueries,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    hir::{
        ids::BodyOwner,
        item::{Item, function::FunctionKind},
        nodes::BodyRoot,
    },
    lower::LoweredModule,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{BodyView, ModuleView},
    declarations::Declaration,
    semantic::signatures::TypedParameter,
    typeck::ModuleSignatures,
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_types::ty::Ty;

pub(crate) fn body_at(
    lowered: &LoweredModule,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<BodyOwner>, Cancelled> {
    let module = &lowered.module;
    let headers = &module.headers;
    let owners = headers
        .functions
        .iter()
        .map(|item| BodyOwner::Function(item.id))
        .chain(headers.consts.iter().map(|item| BodyOwner::Const(item.id)))
        .chain(
            headers
                .statics
                .iter()
                .map(|item| BodyOwner::Static(item.id)),
        );
    let mut best = None;
    for owner in owners {
        cancel.check()?;
        let span = module.nodes.body_root(owner).map(|root| match root {
            BodyRoot::Block(id) => module.block_span(id),
            BodyRoot::Expr(id) => module.expr_span(id),
        });
        if let Some(span) = span
            && span.start < span.end
            && span.start <= offset
            && offset <= span.end
        {
            let len = span.end - span.start;
            if best.as_ref().is_none_or(|(best_len, _)| len < *best_len) {
                best = Some((len, owner));
            }
            continue;
        }
        // Nested signatures belong to the declaration arena, even when the
        // author has not written a function body or a static initializer yet.
        let local = match owner {
            BodyOwner::Function(id)
                if matches!(
                    headers.functions[id.index()].kind,
                    FunctionKind::Local { .. }
                ) =>
            {
                Item::Function(id)
            }
            BodyOwner::Static(id) if module.static_item(id).owner.is_some() => Item::Static(id),
            _ => continue,
        };
        let full = module.item_site(local).full;
        if full.start <= offset && offset < full.end {
            // The initializer owns the gap after its annotation, including
            // '=' and parentheses outside a lowered or still missing root.
            // The static's name and type remain in the declaration arena.
            if let Item::Static(id) = local
                && let Some(ty) = module.static_item(id).ty
                && module.type_ref_span(ty).end <= offset
            {
                return Ok(Some(owner));
            }
            return Ok(None);
        }
    }
    Ok(best.map(|(_, owner)| owner))
}

pub(crate) struct DeclaredParameter<'a> {
    pub(crate) parameter: &'a TypedParameter,
    pub(crate) origin: FileSpan,
}

pub(crate) fn declared_parameter_at<'a>(
    module: ModuleView<'a>,
    signatures: &'a ModuleSignatures,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<DeclaredParameter<'a>>, Cancelled> {
    let lowered = &module.lowered().module;
    for function in signatures.functions() {
        cancel.check()?;
        let span = lowered.item_site(Item::Function(function.id)).full;
        if !(span.start <= offset && offset < span.end) {
            continue;
        }
        for parameter in &function.params {
            cancel.check()?;
            if let Some(span) = lowered.parameter_site(parameter.id).name
                && span.start <= offset
                && offset < span.end
                && let Some(origin) = module.source().span(span)
            {
                return Ok(Some(DeclaredParameter { parameter, origin }));
            }
        }
    }
    Ok(None)
}

impl<'a> SnapshotQueries<'a> {
    /// Returns the narrowest checked type at a physical cursor position.
    pub fn type_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Ty>, AnalysisError> {
        let Some(module) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let ty = match SelectedBody::at(module, offset, cancel)? {
            Some(body) => body.queries(cancel).type_at(offset),
            None => {
                let signatures = module.signatures(cancel)?;
                if let Some(parameter) = declared_parameter_at(module, signatures, offset, cancel)?
                {
                    Some(parameter.parameter.ty.clone())
                } else {
                    signature_type_at(module.lowered(), signatures.signature_facts(), offset)
                }
            }
        };
        cancel.check()?;
        Ok(ty)
    }

    /// Finds a declared member at the given position without checking signatures.
    pub fn declared_member_at(
        &self,
        module: ModuleView<'a>,
        offset: usize,
    ) -> Option<&'a Declaration> {
        DeclarationQueries::new(module.lowered(), module.declarations()).member_at(offset)
    }

    /// Resolves declaration or signature type sites without checking any body.
    pub fn signature_definition_at(
        &self,
        module: ModuleView<'a>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<&'a Declaration>, AnalysisError> {
        let signatures = module.signatures(cancel)?;
        let declarations = module.signature_declarations(cancel)?;
        if let Some(site) = DeclarationQueries::new(module.lowered(), declarations).site_at(offset)
        {
            return Ok(Some(site));
        }
        let sites = SourceSites::build(module.lowered(), &module.syntax(), cancel)?;
        Ok(type_reference_at(
            module.lowered(),
            &sites,
            signatures.signature_facts(),
            declarations,
            offset,
        )
        .flatten())
    }

    /// Returns only checked signature annotations; body annotations have no facts here.
    pub fn signature_type_at(
        &self,
        module: ModuleView<'a>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Ty>, AnalysisError> {
        let signatures = module.signatures(cancel)?;
        Ok(signature_type_at(
            module.lowered(),
            signatures.signature_facts(),
            offset,
        ))
    }

    /// Returns types only within the selected body's authored lexical extent.
    pub fn body_type_at(&self, body: &BodyView<'_>, offset: usize) -> Option<Ty> {
        body_contains(body, offset)
            .then(|| {
                type_at_in(
                    body.lowered(),
                    body.type_table(),
                    Some(body.body_owner()),
                    offset,
                )
            })
            .flatten()
    }

    /// Returns a checked member receiver within the selected body only.
    pub fn body_member_receiver_type(&self, body: &BodyView<'_>, offset: usize) -> Option<Ty> {
        body_contains(body, offset)
            .then(|| member_receiver_in(body.lowered(), body.type_table(), offset))
            .flatten()
            .map(|(_, ty)| ty)
    }
}

fn body_contains(body: &BodyView<'_>, offset: usize) -> bool {
    let item = match body.body_owner() {
        BodyOwner::Function(id) => Item::Function(id),
        BodyOwner::Const(id) => Item::Const(id),
        BodyOwner::Static(id) => Item::Static(id),
    };
    let span = body.lowered().module.item_site(item).full;
    span.start <= offset && offset <= span.end
}
