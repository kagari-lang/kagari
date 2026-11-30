//! Declaration queries stop before body name resolution, typing or const evaluation.
use crate::{
    DeclaredAnalysis, DiagnosticBuffer,
    analysis::{
        AnalysisDatabase,
        error::AnalysisError,
        ownership,
        source_preparation::{self, ParsedModule, PreparedSource, SourcePreparer},
    },
    declarations::{Declaration, DeclarationId, Declarations},
    declare_analysis,
    imports::{ModuleGraph, SourceUnit},
    lower::LoweredModule,
    resolver::resolved::DeclarationNames,
};

use kagari_common::{cancellation::CancellationToken, identity::metadata::DefinitionMetadata};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::{FileId, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_syntax::ast::module::ModuleSyntax;
use kagari_types::declaration::module::DeclarationError;
use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod tests;

/// Check attribute names before publishing header diagnostics; `lang` has its own validator.
pub(crate) fn validate_attribute_names(
    lowered: &LoweredModule,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    for attribute in &lowered.module.attributes {
        cancel.check()?;
        let kind = match attribute.name.as_str() {
            "meta" | "lang" => continue,
            "reflect" | "requires" | "profile" => DiagnosticKind::UnsupportedAttribute {
                name: attribute.name.clone(),
            },
            name if name.starts_with("tool::") => continue,
            _ => DiagnosticKind::UnknownAttribute {
                name: attribute.name.clone(),
            },
        };
        diagnostics.push(Diagnostic::error(kind).with_span(attribute.span));
    }
    Ok(())
}

/// Parsed/lowered source with module imports and declaration names, before type checking.
///
/// Owns no checked function-body facts. The lowered arena is shared with later stages;
/// [`Self::declarations`] contains declaration sites, not body-local bindings.
#[derive(Debug)]
pub struct FileDeclarations {
    pub(super) parsed: ParsedModule,
    pub(super) declared: DeclaredAnalysis,
    diagnostics: Arc<DiagnosticBuffer>,
}

impl FileDeclarations {
    /// Borrows the physical or synthetic source analyzed by this declaration result.
    pub fn source(&self) -> &SourceFile {
        &self.declared.lowered.source
    }

    /// Returns the retained AST for this logical module and source revision.
    pub fn syntax(&self) -> ModuleSyntax {
        self.parsed.syntax()
    }

    /// Borrows the structural lowering and origins matching these declarations.
    pub fn lowered(&self) -> &LoweredModule {
        &self.declared.lowered
    }

    /// Named declarations, members and generic parameters; no local bindings.
    pub fn declarations(&self) -> &Declarations {
        &self.declared.record.declarations
    }

    /// Borrows module-level name/import resolution without lexical body bindings.
    pub fn names(&self) -> &DeclarationNames {
        self.declared.record.names.facts()
    }

    /// Parse and declaration diagnostics, excluding name/type errors in bodies.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
}

/// Immutable declarations and import graph for supplied sources, inline modules and bundled core.
///
/// `files` maps each `FileId` to a shared [`FileDeclarations`]. Inline modules have
/// synthetic file IDs while retaining their physical source origin and byte offsets.
/// Later signature queries retain this snapshot rather than independently recollecting
/// its declaration sites.
#[derive(Debug, Clone)]
pub struct DeclarationSnapshot {
    /// Returns the input source snapshot revision.
    revision: Revision,
    pub(super) graph: Arc<ModuleGraph>,
    pub(super) files: Arc<BTreeMap<FileId, Arc<FileDeclarations>>>,
}

impl DeclarationSnapshot {
    /// Returns the input source snapshot revision.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Finds declarations for an exact physical or synthetic file ID.
    pub fn file(&self, id: FileId) -> Option<&Arc<FileDeclarations>> {
        self.files.get(&id)
    }

    /// Enumerates the snapshot's supplied documents, inline modules and bundled core.
    /// Source identities and declarations remain owned by this snapshot.
    pub fn files(&self) -> impl Iterator<Item = &FileDeclarations> {
        self.files.values().map(AsRef::as_ref)
    }

    /// Source text retained by this snapshot, including authored origins of views.
    pub fn source(&self, id: FileId) -> Option<&SourceFile> {
        self.files.values().find_map(|file| {
            let source = file.source();
            if source.id() == id {
                Some(source)
            } else {
                source.copied_sources().find(|original| original.id() == id)
            }
        })
    }

    /// Borrows the resolved module graph shared by these declarations.
    pub fn module_graph(&self) -> &ModuleGraph {
        &self.graph
    }

    /// Finds a scoped identity in this retained declaration snapshot.
    pub fn declaration(&self, id: &DeclarationId) -> Option<&Declaration> {
        self.files.values().find_map(|file| {
            let id = ownership::locate(id, file.declarations().definitions())?;
            file.declarations().get(&id)
        })
    }
}

impl AnalysisDatabase {
    /// Parses/lowers sources and resolves imports and declaration names without checking bodies.
    ///
    /// Includes bundled core and recursively discovered inline modules.
    /// Source errors remain in each file's diagnostics. The returned snapshot pairs
    /// each logical lowering with its parse and resolves names using the current inputs.
    ///
    /// # Errors
    ///
    /// Returns [`AnalysisError`] for cancellation, invalid source inputs, invalid
    /// identity metadata or import solver failure.
    pub fn declarations(
        &mut self,
        source: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<DeclarationSnapshot, AnalysisError> {
        cancel.check()?;
        let mut lowered_files = self.prepare_core(cancel)?;
        let project = source_preparation::prepare(
            SourcePreparer {
                inline_ids: &mut self.inline_ids,
                limits: self.parse_limits,
            },
            &source,
            cancel,
        )?;
        cancel.check()?;

        // Competing bundled core owners are input errors; two supplied files claiming one
        // module must both reach the import solver so it can diagnose ambiguity.
        for (id, prepared) in &project {
            cancel.check()?;
            if lowered_files.contains_key(id)
                || lowered_files.values().any(|library| {
                    library.lowered.source.module_identity()
                        == prepared.lowered.source.module_identity()
                })
            {
                return Err(DeclarationError(
                    "source conflicts with library declaration input".into(),
                )
                .into());
            }
        }
        lowered_files.extend(project);
        #[cfg(test)]
        let limits = self.import_solver_limits;
        #[cfg(not(test))]
        let limits = None;
        let modules = lowered_files.values().map(|file| file.lowered.as_ref());
        let graph = ModuleGraph::build_with_limits(
            modules,
            &self.definitions,
            source.packages(),
            &self.core,
            cancel,
            limits,
        )?;
        self.finish_declarations(source.revision(), lowered_files, Arc::new(graph), cancel)
    }

    fn finish_declarations(
        &self,
        revision: Revision,
        lowered_files: BTreeMap<FileId, PreparedSource>,
        graph: Arc<ModuleGraph>,
        cancel: &CancellationToken,
    ) -> Result<DeclarationSnapshot, AnalysisError> {
        let mut files = BTreeMap::new();
        for (id, PreparedSource { parsed, lowered }) in lowered_files {
            cancel.check()?;
            let imports = graph
                .imports_for(&SourceUnit::of(&lowered, &graph.catalog.definitions))
                .expect("declared module is in graph")
                .clone();
            let declared = declare_analysis(
                lowered,
                imports,
                graph.catalog.clone(),
                &self.definitions,
                cancel,
            )?;
            let mut diagnostics = declared.record.names.diagnostics.clone();
            diagnostics.extend(parsed.diagnostics().cloned());
            let metadata =
                DefinitionMetadata::checked(self.definitions.snapshot(), declared, cancel)?;
            let definitions = metadata.definitions().clone();
            let mut declared = metadata.into_records();
            Arc::make_mut(&mut declared.record)
                .declarations
                .publish_definitions(definitions);
            let file = Arc::new(FileDeclarations {
                parsed,
                declared,
                diagnostics: Arc::new(diagnostics),
            });
            files.insert(id, file);
        }
        cancel.check()?;
        Ok(DeclarationSnapshot {
            revision,
            graph,
            files: Arc::new(files),
        })
    }
}
