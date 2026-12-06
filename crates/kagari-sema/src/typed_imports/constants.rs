//! Canonical imported constant facts, never initializer syntax or alias-based identities.

use std::sync::Arc;

use crate::{
    PreparedSignatures,
    aggregates::AggregateCatalog,
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
    typeck::{constant_facts::CheckedConstants, scalar::ScalarValue},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{collections::HashMap, imports::SourceItem, imports::scope::DeclarationNames};
use kagari_source::{diagnostic::Severity, identity::FileId};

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
        modules: &HashMap<FileId, &PreparedSignatures>,
        checked: &HashMap<FileId, Arc<CheckedConstants>>,
        names: &DeclarationNames,
        aggregates: &AggregateCatalog,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut result = Self::default();
        let mut sources = names.catalog.reachable_sources(&names.items, cancel)?;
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
                .matches(&module.lowered, &module.record.names.facts.catalog)
            {
                continue;
            }
            let Some(facts) = checked.get(&source.unit.file) else {
                continue;
            };
            if facts
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
            {
                continue;
            }
            let Some(value) = facts.values.get(&id) else {
                continue;
            };
            // Evaluation can retain recovery facts. Only matching, const-safe
            // declared/inferred types may cross the import boundary.
            if facts.types.get(&id) != Some(&value.ty()) {
                continue;
            }
            let Some(site) = module.record.declarations.target(ResolvedName::Const(id)) else {
                continue;
            };
            let DeclarationId::Definition(definition) = &site.id else {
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
