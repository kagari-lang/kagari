//! Physical cursor routing over a retained semantic snapshot.
use crate::{
    file::{FileQueries, type_reference_target_at},
    navigation::NavigationIndex,
    sites::SourceSites,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::imports::{ResolvedTarget, SourceItem};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
    typeck::table::ResolvedTypeTarget,
};
use kagari_source::identity::FileId;
use std::{cell::RefCell, collections::HashMap};

/// Editor queries and query-local indexes tied to one exact snapshot.
#[derive(Debug)]
pub struct SnapshotQueries<'a> {
    pub(crate) analysis: &'a ProjectView,
    pub(crate) navigation: RefCell<HashMap<FileId, NavigationIndex<'a>>>,
}

impl<'a> SnapshotQueries<'a> {
    /// Borrows an immutable semantic snapshot without preparing navigation.
    pub fn new(analysis: &'a ProjectView) -> Self {
        Self {
            analysis,
            navigation: RefCell::new(HashMap::new()),
        }
    }

    /// Select the innermost inline module at an editor position in a physical file.
    pub fn analysis_at(&self, file: FileId, offset: usize) -> Option<ModuleView<'a>> {
        let physical = self.analysis.module(file)?;
        self.analysis
            .modules()
            .filter(|candidate| {
                let source = candidate.source();
                source.origin_id() == file
                    && source
                        .inline_range()
                        .is_some_and(|range| range.start <= offset && offset < range.end)
            })
            .min_by_key(|candidate| {
                let range = candidate.source().inline_range().expect("inline candidate");
                range.end - range.start
            })
            .or(Some(physical))
    }

    /// Checks one logical module and opens cursor projections over its exact facts.
    pub fn module(
        &self,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<Option<FileQueries<'a>>, AnalysisError> {
        self.analysis
            .module(file)
            .map(|module| FileQueries::new(module, cancel))
            .transpose()
    }

    /// Finds a semantic declaration at a physical use or declaration site.
    pub fn definition_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<&'a Declaration>, AnalysisError> {
        let Some(module) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let query = FileQueries::new(module, cancel)?;
        if let Some(declaration) = query.definition_at(offset) {
            return Ok(Some(declaration));
        }
        let facts = query.facts;
        let sites = SourceSites::build(&facts.lowered, &module.syntax(), cancel)?;
        let target = if let Some(Some(ResolvedTypeTarget::AssociatedType(member))) =
            type_reference_target_at(&facts.lowered, &sites, facts.typed.type_table(), offset)
        {
            let Some(node) = self.analysis.module_graph().node(member.module()) else {
                return Ok(None);
            };
            let Some(target) = self.analysis.module(node.file) else {
                return Ok(None);
            };
            return Ok(target
                .signature_declarations(cancel)?
                .get(&DeclarationId::Definition(member)));
        } else {
            self.source_target_at(file, offset, cancel)?
        };
        let Some(ResolvedTarget::Source(target)) = target.map(|hit| hit.target) else {
            return Ok(None);
        };
        let Some(target_module) = self.analysis.module(target.unit.file) else {
            return Ok(None);
        };
        if !target.unit.matches(
            target_module.lowered(),
            &self.analysis.module_graph().catalog,
        ) {
            return Ok(None);
        }
        let declarations = target_module.signature_declarations(cancel)?;
        Ok(if let SourceItem::Variant(id) = target.item {
            declarations.variant(id)
        } else {
            ResolvedName::from_source_item(target.item).and_then(|name| declarations.target(name))
        })
    }
}
