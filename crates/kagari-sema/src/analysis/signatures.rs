//! Signature queries stop before body analysis; body environments additionally
//! prepare checked constant prerequisites before projecting imported values.

use crate::semantic::selection::BodySelection;
use crate::{
    AnalysisResult, DiagnosticBuffer, PreparedSignatures,
    aggregates::{AggregateCatalog, implementations::overlap::ImplementationOverlapIndex},
    analysis::{
        AnalysisDatabase,
        declarations::{DeclarationSnapshot, FileDeclarations},
        error::AnalysisError,
    },
    declarations::Declarations,
    resolver::resolve::BodyResolver,
    semantic::signatures::BodySignatures,
    typeck::{
        BodyInputs, ModuleSignatures,
        check::{check_bodies_controlled, prepare_body_signatures},
        const_budget::ConstLimits,
        constant_facts::CheckedConstants,
    },
    typed_imports::{
        constants::ImportedConstants,
        functions::{FunctionCatalog, ImportedFunctions},
        statics::ImportedStatics,
        types::TypeCatalog,
    },
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    imports::{ModuleGraph, SourceItem},
    lower::LoweredModule,
};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::{
    diagnostic::Diagnostic,
    identity::{FileId, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_syntax::ast::module::ModuleSyntax;
use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod tests;

/// One file's declaration snapshot plus checked signature facts and accumulated diagnostics.
#[derive(Debug, Clone)]
pub struct FileSignatures {
    pub(super) declaration: Arc<FileDeclarations>,
    pub(super) prepared: PreparedSignatures,
    /// Returns accumulated diagnostics through the signature stage, excluding function bodies.
    diagnostics: Arc<DiagnosticBuffer>,
}

impl FileSignatures {
    /// Borrows the exact lowering owning all signature HIR IDs and origins.
    pub fn lowered(&self) -> &LoweredModule {
        &self.prepared.lowered
    }

    /// Returns the retained AST for this logical module without preparing bodies.
    pub fn syntax(&self) -> ModuleSyntax {
        self.declaration.syntax()
    }

    /// Borrows the source retained by the declaration stage.
    pub fn source(&self) -> &SourceFile {
        self.declaration.source()
    }

    /// Borrows declaration identities and imported type bindings used by signature checking.
    pub fn declarations(&self) -> &Declarations {
        &self.prepared.record.declarations
    }

    /// Borrows checked signatures and their recoverable signature diagnostics.
    pub fn signatures(&self) -> &Arc<AnalysisResult<ModuleSignatures>> {
        &self.prepared.record.signatures
    }

    /// Returns accumulated diagnostics through the signature stage, excluding function bodies.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    fn required_constant_owners(
        &self,
        aggregates: &AggregateCatalog,
        cancel: &CancellationToken,
    ) -> Result<HashSet<FileId>, Cancelled> {
        let mut owners = HashSet::default();
        owners.insert(self.source().id());
        let names = &self.prepared.record.names.facts;
        // Select the owners eligible for ImportedConstants::bindings. That projection
        // still validates exact source units and checked values after preparation.
        for source in names.catalog.reachable_sources(&names.items, cancel)? {
            cancel.check()?;
            if matches!(source.item, SourceItem::Const(_)) {
                owners.insert(source.unit.file);
            }
        }
        if let Some(importer) = names.items.source_unit() {
            for (_, member) in aggregates.inherent_consts() {
                cancel.check()?;
                if member.source.unit != *importer
                    && names
                        .catalog
                        .allows(member.visibility, &member.source.unit, importer)
                {
                    owners.insert(member.source.unit.file);
                }
            }
        }
        Ok(owners)
    }
}

/// Checked signatures for all declaration files, before function-body checking.
///
/// Retains a [`DeclarationSnapshot`], a `FileId -> Arc<FileSignatures>` map and a
/// shared aggregate catalog. Body queries derive visible function/aggregate inputs
/// from this snapshot. Completing aggregate contracts can add signature diagnostics.
#[derive(Debug, Clone)]
pub struct SignatureSnapshot {
    pub(super) declarations: DeclarationSnapshot,
    pub(super) files: Arc<BTreeMap<FileId, Arc<FileSignatures>>>,
    aggregates: Arc<AggregateCatalog>,
}

impl SignatureSnapshot {
    /// Shared parser/name/signature validity, before body diagnostic presentation.
    pub(super) fn shared_inputs_valid(&self) -> bool {
        self.files.values().all(|file| {
            file.declaration.parsed.physical_diagnostics().is_empty()
                && file.prepared.record.names.diagnostics().is_empty()
                && file.prepared.record.signatures.diagnostics().is_empty()
        })
    }

    /// Checks local constants and visible constant providers before projecting imports.
    /// For a full snapshot, prepares and retains every file's environment.
    pub(super) fn body_environments(
        &self,
        selected_file: Option<FileId>,
        const_limits: ConstLimits,
        cancel: &CancellationToken,
    ) -> Result<HashMap<FileId, BodyEnvironment<'_>>, AnalysisError> {
        cancel.check()?;
        let selected = if let Some(id) = selected_file {
            let Some(file) = self.file(id) else {
                return Ok(HashMap::default());
            };
            let aggregates = self.aggregates.for_module(
                file.source().module_identity(),
                self.module_graph(),
                cancel,
            )?;
            let owners = file.required_constant_owners(&aggregates, cancel)?;
            Some((id, owners, aggregates))
        } else {
            None
        };
        let catalog = FunctionCatalog::new(self.files.values().map(|file| &file.prepared));
        let modules = self
            .files
            .values()
            .map(|file| (file.source().id(), &file.prepared))
            .collect();
        let mut checked = HashMap::default();
        let mut result = HashMap::default();
        for (id, file) in self.files.iter() {
            cancel.check()?;
            let aggregates = match &selected {
                Some((selected, _, aggregates)) if selected == id => aggregates.clone(),
                Some((_, owners, _)) if !owners.contains(id) => continue,
                _ => self.aggregates.for_module(
                    file.source().module_identity(),
                    self.module_graph(),
                    cancel,
                )?,
            };
            let prepared = &file.prepared;
            let record = &prepared.record;
            let mut imported_functions = catalog.bindings(&record.names.facts, cancel)?;
            imported_functions.include_inherent_methods(&aggregates);
            let imported_statics =
                ImportedStatics::bindings(&modules, &record.names.facts, cancel)?;
            let signatures = prepare_body_signatures(
                record.signatures.facts(),
                &record.declarations,
                &aggregates,
                cancel,
            )?;
            let resolver =
                BodyResolver::constants(&prepared.lowered.module, &record.names.facts, cancel)?;
            // Type checking uses lexical handles from resolution, not navigation records.
            // Materialize binding declarations only when emitting the final body result.
            let constants = check_bodies_controlled(
                &prepared.lowered,
                resolver.constant_names(),
                &record.declarations,
                BodyInputs {
                    const_limits,
                    selection: BodySelection::Constants,
                    signatures: &record.signatures,
                    body_signatures: &signatures,
                    imported_functions: &imported_functions,
                    imported_statics: &imported_statics,
                    imported_constants: &ImportedConstants::default(),
                    constants: None,
                    aggregates: &aggregates,
                },
                cancel,
            )?;
            let constants = Arc::new(CheckedConstants {
                types: constants.facts.consts,
                values: constants.facts.const_values,
                table: constants.facts.type_table,
                diagnostics: constants.diagnostics,
            });
            checked.insert(*id, constants.clone());
            if selected_file.is_none_or(|selected| selected == *id) {
                result.insert(
                    *id,
                    BodyEnvironment {
                        resolver,
                        signatures,
                        imported_functions,
                        imported_statics,
                        imported_constants: Default::default(),
                        constants: Some(constants),
                        aggregates,
                    },
                );
            }
        }
        for (id, environment) in &mut result {
            environment.imported_constants = ImportedConstants::bindings(
                &modules,
                &checked,
                &self.files[id].prepared.record.names.facts,
                &environment.aggregates,
                cancel,
            )?;
        }
        cancel.check()?;
        Ok(result)
    }

    /// Returns the declaration input snapshot revision.
    pub fn revision(&self) -> Revision {
        self.declarations.revision()
    }

    /// Finds checked signatures for an exact file ID, or `None` if absent.
    pub fn file(&self, id: FileId) -> Option<&Arc<FileSignatures>> {
        self.files.get(&id)
    }

    /// Borrows the declaration-stage inputs retained by this snapshot.
    pub fn declaration_snapshot(&self) -> &DeclarationSnapshot {
        &self.declarations
    }

    pub(crate) fn aggregate_catalog(&self) -> &AggregateCatalog {
        &self.aggregates
    }

    /// Borrows the declaration snapshot's resolved import graph.
    pub fn module_graph(&self) -> &ModuleGraph {
        self.declarations.module_graph()
    }
}

/// Semantic dependencies required to check one file's bodies.
pub(crate) struct BodyEnvironment<'a> {
    /// Name facts and lexical state already visited for constant checking.
    pub resolver: BodyResolver<'a>,
    /// Normalized local callable/static contracts shared with every body result.
    pub signatures: Arc<BodySignatures>,
    /// Callable signatures selected by the file's imports, including inherent methods.
    pub imported_functions: ImportedFunctions,
    /// Runtime static types and rebinding permissions selected by imports.
    pub imported_statics: ImportedStatics,
    /// Validated scalar values selected by source imports.
    pub imported_constants: ImportedConstants,
    /// Constant prerequisites already checked within this request.
    pub constants: Option<Arc<CheckedConstants>>,
    /// Aggregate and implementation contracts visible to this file.
    pub aggregates: AggregateCatalog,
}

impl AnalysisDatabase {
    /// Prepares declarations and checked signatures without analyzing function bodies.
    ///
    /// Builds imported type projections and aggregate contracts across the supplied sources.
    /// Ordinary source errors remain in per-file diagnostics.
    ///
    /// # Errors
    ///
    /// Returns [`AnalysisError`] for cancellation, failed declaration preparation or invalid identities.
    pub fn signatures(
        &mut self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<SignatureSnapshot, AnalysisError> {
        let declarations = self.declarations(source, cancel)?;
        self.prepare_signatures(declarations, cancel)
    }

    pub(super) fn prepare_signatures(
        &self,
        declarations: DeclarationSnapshot,
        cancel: &CancellationToken,
    ) -> Result<SignatureSnapshot, AnalysisError> {
        let catalog = TypeCatalog::new(declarations.files.values().map(|file| &file.declared));
        let mut imported_types = HashMap::default();
        for (id, file) in declarations.files.iter() {
            cancel.check()?;
            imported_types.insert(*id, catalog.bindings(file.names(), cancel)?);
        }
        let mut files = BTreeMap::new();
        let mut budget = declarations.graph.catalog.remaining_declarations();
        for (id, declaration) in declarations.files.iter() {
            cancel.check()?;
            let imported = imported_types.remove(id).expect("declared type bindings");
            let prepared =
                declaration
                    .declared
                    .clone()
                    .check_signatures(imported, &mut budget, cancel)?;
            let mut diagnostics = declaration
                .diagnostics()
                .iter()
                .cloned()
                .collect::<DiagnosticBuffer>();
            diagnostics.extend(prepared.record.signatures.diagnostics().iter().cloned());

            let result = Arc::new(FileSignatures {
                declaration: declaration.clone(),
                prepared,
                diagnostics: Arc::new(diagnostics),
            });
            files.insert(*id, result);
        }
        let mut aggregates = AggregateCatalog::default();
        for file in files.values() {
            let prepared = &file.prepared;
            aggregates.add_module(
                &prepared.lowered,
                &prepared.record.declarations,
                prepared.record.signatures.facts(),
                cancel,
            )?;
        }
        let mut overlaps = ImplementationOverlapIndex::default();
        for file in files.values() {
            overlaps.add_module(file.lowered(), file.declarations(), &aggregates, cancel)?;
        }
        for file in files.values_mut() {
            let visible = aggregates.for_module(
                file.source().module_identity(),
                &declarations.graph,
                cancel,
            )?;
            let prepared = &file.prepared;
            if let Some(signatures) =
                prepared.completed_signatures(&visible, &mut overlaps, cancel)?
            {
                let file = Arc::make_mut(file);
                let record = Arc::make_mut(&mut file.prepared.record);
                record.signatures = signatures;
                let mut diagnostics: DiagnosticBuffer =
                    file.declaration.diagnostics().iter().cloned().collect();
                diagnostics.extend(record.signatures.diagnostics().iter().cloned());
                file.diagnostics = Arc::new(diagnostics);
            }
        }
        cancel.check()?;
        Ok(SignatureSnapshot {
            declarations,
            files: Arc::new(files),
            aggregates: Arc::new(aggregates),
        })
    }
}
