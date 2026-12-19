//! Canonical imported constant facts, never initializer syntax or alias-based identities.

use crate::{
    aggregates::CatalogView,
    db::signatures::SignedModule,
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
    typeck::{constant_facts::OwnerConstants, scalar::ScalarValue},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    imports::SourceItem,
    imports::scope::DeclarationNames,
};
use kagari_source::identity::FileId;

/// A checked scalar and its original declaration, shared by every import alias.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedConstant {
    /// Navigation and canonical declaration identity, not the importing alias.
    pub site: Declaration,
    /// Validated by the declaring module's ordinary constant checker/evaluator.
    pub value: ScalarValue,
}

/// Imported constants keyed by semantic definition identity.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportedConstants {
    constants: HashMap<DefinitionId, ImportedConstant>,
}

impl ImportedConstants {
    /// Finds the checked owner fact without interpreting source spelling.
    pub fn get(&self, id: &DefinitionId) -> Option<&ImportedConstant> {
        self.constants.get(id)
    }

    pub(crate) fn bindings(
        modules: &HashMap<FileId, &SignedModule>,
        checked: &HashMap<FileId, OwnerConstants>,
        names: &DeclarationNames,
        aggregates: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut result = Self::default();
        let mut sources = names
            .imports
            .foreign_sources()
            .filter(|source| matches!(source.item, SourceItem::Const(_)))
            .collect::<HashSet<_>>();
        if let Some(importer) = names.items.source_unit() {
            for (_, member) in aggregates.inherent_consts() {
                cancel.check()?;
                if member.source.unit != *importer
                    && names
                        .catalog
                        .allows(member.visibility, &member.source.unit, importer)
                {
                    sources.insert(member.source);
                }
            }
        }
        for source in sources {
            cancel.check()?;
            let SourceItem::Const(id) = source.item else {
                continue;
            };
            let Some(module) = modules.get(&source.unit.file) else {
                continue;
            };
            if !source
                .unit
                .matches(&module.lowered, &module.names.facts.catalog)
            {
                continue;
            }
            let Some(facts) = checked.get(&source.unit.file) else {
                continue;
            };

            let Some(site) = module.declarations.target(ResolvedName::Const(id)) else {
                continue;
            };
            let DeclarationId::Definition(definition) = &site.id else {
                continue;
            };
            let Some(value) = facts.value(id, definition) else {
                continue;
            };
            result.constants.insert(
                definition.clone(),
                ImportedConstant {
                    site: site.clone(),
                    value: value.clone(),
                },
            );
        }
        Ok(result)
    }
}
