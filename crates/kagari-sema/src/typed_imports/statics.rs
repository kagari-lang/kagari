//! Runtime static contracts projected from checked declaration signatures.

use crate::{
    PreparedSignatures,
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::HashMap, hir::writeability::Writeability, imports::SourceItem,
    imports::scope::DeclarationNames,
};
use kagari_source::identity::FileId;
use kagari_types::ty::Ty;

/// A canonical foreign runtime cell contract; importing never evaluates its initializer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedStatic {
    /// Semantic declaration identity shared by all aliases.
    pub declaration: DefinitionId,
    /// Original declaration/navigation site.
    pub site: Declaration,
    /// Required declared semantic type, not an inferred initializer value.
    pub ty: Ty,
    /// Permission to rebind the cell through ordinary assignment.
    pub writeability: Writeability,
}

/// Foreign runtime cell facts keyed by semantic definition identity.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedStatics {
    statics: HashMap<DefinitionId, ImportedStatic>,
}

impl ImportedStatics {
    /// Finds a canonical imported static, independently of local alias spelling.
    pub fn get(&self, id: &DefinitionId) -> Option<&ImportedStatic> {
        self.statics.get(id)
    }

    pub(crate) fn bindings(
        modules: &HashMap<FileId, &PreparedSignatures>,
        names: &DeclarationNames,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut result = Self::default();
        for source in names.catalog.reachable_sources(&names.items, cancel)? {
            cancel.check()?;
            let SourceItem::Static(id) = source.item else {
                continue;
            };
            let Some(module) = modules.get(&source.unit.file) else {
                continue;
            };
            if !source
                .unit
                .matches(&module.lowered, &module.record.names.facts.catalog)
            {
                continue;
            }
            let Some(ty) = module.record.signatures.facts.statics.get(&id) else {
                continue;
            };
            let Some(site) = module.record.declarations.target(ResolvedName::Static(id)) else {
                continue;
            };
            let DeclarationId::Definition(declaration) = &site.id else {
                continue;
            };
            result.statics.insert(
                declaration.clone(),
                ImportedStatic {
                    declaration: declaration.clone(),
                    site: site.clone(),
                    ty: ty.clone(),
                    writeability: module.lowered.module.static_item(id).writeability,
                },
            );
        }
        Ok(result)
    }
}
