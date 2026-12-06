//! Cursor projections that deliberately stop at declaration, signature or selected-body depth.

use crate::{
    declarations::DeclarationQueries,
    file::{member_receiver_type_in, type_annotations_at, type_at_in, type_reference_at},
    sites::SourceSites,
    snapshot::SnapshotQueries,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::{ids::BodyOwner, item::Item};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{BodyView, ModuleView},
    declarations::Declaration,
};
use kagari_types::ty::Ty;

impl<'a> SnapshotQueries<'a> {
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
        Ok(
            type_annotations_at(module.lowered(), signatures.signature_facts(), offset)
                .min_by_key(|(len, _)| *len)
                .map(|(_, ty)| ty),
        )
    }

    /// Returns types only within the selected body's authored lexical extent.
    pub fn body_type_at(&self, body: &BodyView<'_>, offset: usize) -> Option<Ty> {
        body_contains(body, offset)
            .then(|| type_at_in(body.lowered(), body.type_table(), offset))
            .flatten()
    }

    /// Returns a checked member receiver within the selected body only.
    pub fn body_member_receiver_type(&self, body: &BodyView<'_>, offset: usize) -> Option<Ty> {
        body_contains(body, offset)
            .then(|| member_receiver_type_in(body.lowered(), body.type_table(), offset))
            .flatten()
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
