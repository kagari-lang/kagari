//! Runtime static contracts projected from checked declaration signatures.

use crate::{
    PreparedSignatures,
    collections::HashMap,
    declarations::Declaration,
    hir::writeability::Writeability,
    imports::{SourceDeclRef, SourceItem},
    resolver::resolved::{DeclarationNames, ResolvedName},
    types::TypeId,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_source::identity::FileId;

/// A canonical foreign runtime cell contract; importing never evaluates its initializer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedStatic {
    /// Semantic declaration identity shared by all aliases.
    pub declaration: DefinitionId,
    /// Original declaration/navigation site.
    pub site: Declaration,
    /// Required declared semantic type, not an inferred initializer value.
    pub ty: TypeId,
    /// Permission to rebind the cell through ordinary assignment.
    pub writeability: Writeability,
}

/// Foreign runtime cell facts keyed by complete source-unit declaration references.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedStatics {
    statics: HashMap<SourceDeclRef, ImportedStatic>,
}

impl ImportedStatics {
    /// Finds a canonical imported static, independently of local alias spelling.
    pub fn get(&self, source: &SourceDeclRef) -> Option<&ImportedStatic> {
        self.statics.get(source)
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
            let target = ResolvedName::Static(id);
            let Some(declaration) = module.record.declarations.definition(target) else {
                continue;
            };
            result.statics.insert(
                source,
                ImportedStatic {
                    declaration: declaration.clone(),
                    site: module
                        .record
                        .declarations
                        .target(target)
                        .expect("static declaration")
                        .clone(),
                    ty: ty.clone(),
                    writeability: module.lowered.module.static_item(id).writeability,
                },
            );
        }
        Ok(result)
    }
}
