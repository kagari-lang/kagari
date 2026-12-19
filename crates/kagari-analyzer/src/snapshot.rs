//! Physical cursor routing over a retained semantic snapshot.
use crate::{
    declarations::DeclarationQueries,
    file::{FileQueries, SelectedBody, type_reference_at, type_reference_target_at},
    namespaces::selected_targets,
    navigation::{NavigationIndex, cursor_hits},
    sites::SourceSites,
    staged::{DeclaredParameter, declared_parameter_at},
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::{
    hir::ids::{BodyOwner, HirOwner},
    imports::{NamespaceId, ResolvedTarget, SourceItem},
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId},
    resolver::resolved::{ResolvedName, ResolvedNames},
    typeck::table::{ResolvedTypeTarget, TypeReferenceFacts},
};
use kagari_source::identity::{FileId, FileSpan};
use std::{cell::RefCell, collections::HashMap};

pub(crate) enum CursorTarget<'a> {
    Declaration(Declaration),
    Parameter(DeclaredParameter<'a>),
    Namespace(NamespaceId),
}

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
    ) -> Result<Option<Declaration>, AnalysisError> {
        let Some((module, target)) = self.target_at(file, offset, cancel)? else {
            return Ok(None);
        };
        match target {
            CursorTarget::Declaration(declaration) => Ok(Some(declaration)),
            CursorTarget::Parameter(site) => {
                // A signature carries the authored parameter and its type. The
                // body owns lexical BindingIds, needed only by this identity query.
                let HirOwner::Body(BodyOwner::Function(owner)) = site.parameter.id.owner() else {
                    return Ok(None);
                };
                let body =
                    SelectedBody::for_owner(module, ResolvedName::Function(owner), offset, cancel)?;
                let declaration = body
                    .as_ref()
                    .and_then(|body| body.queries(cancel).definition_at(offset).cloned());
                cancel.check()?;
                Ok(declaration)
            }
            CursorTarget::Namespace(_) => Ok(None),
        }
    }

    /// Returns an authored navigation destination without allocating a parameter binding ID.
    pub fn definition_location(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<FileSpan>, AnalysisError> {
        Ok(match self.target_at(file, offset, cancel)? {
            Some((_, CursorTarget::Declaration(declaration))) => declaration.source_location(),
            Some((_, CursorTarget::Parameter(site))) => Some(site.origin),
            _ => None,
        })
    }

    fn target_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<(ModuleView<'a>, CursorTarget<'a>)>, AnalysisError> {
        let Some(module) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let selected = SelectedBody::at(module, offset, cancel)?;
        let query = selected.as_ref().map(|body| body.queries(cancel));
        let target = self.cursor_target(module, query.as_ref(), offset, cancel)?;
        cancel.check()?;
        Ok(target.map(|target| (module, target)))
    }

    pub(crate) fn cursor_target(
        &self,
        module: ModuleView<'a>,
        query: Option<&FileQueries<'_>>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<CursorTarget<'a>>, AnalysisError> {
        if let Some(query) = query {
            if let Some(declaration) = query.definition_at(offset) {
                cancel.check()?;
                return Ok(Some(CursorTarget::Declaration(declaration.clone())));
            }
            let facts = query.facts();
            return self.cursor_fallback(
                module,
                Some(facts.names),
                facts.typed.type_table(),
                query.sites()?,
                offset,
                cancel,
            );
        }
        let lowered = module.lowered();
        if let Some(declaration) =
            DeclarationQueries::new(lowered, module.declarations()).site_at(offset)
        {
            return Ok(Some(CursorTarget::Declaration(declaration.clone())));
        }
        let signatures = module.signatures(cancel)?;
        if let Some(parameter) = declared_parameter_at(module, signatures, offset, cancel)? {
            return Ok(Some(CursorTarget::Parameter(parameter)));
        }
        let declarations = module.signature_declarations(cancel)?;
        if let Some(declaration) = DeclarationQueries::new(lowered, declarations).site_at(offset) {
            return Ok(Some(CursorTarget::Declaration(declaration.clone())));
        }
        let sites = SourceSites::at(lowered, &module.syntax(), offset, cancel)?;
        let table = signatures.signature_facts();
        if let Some(declaration) =
            type_reference_at(lowered, &sites, table, declarations, offset).flatten()
        {
            return Ok(Some(CursorTarget::Declaration(declaration.clone())));
        }
        self.cursor_fallback(module, None, table, &sites, offset, cancel)
    }

    fn cursor_fallback(
        &self,
        module: ModuleView<'_>,
        names: Option<&ResolvedNames>,
        table: &impl TypeReferenceFacts,
        sites: &SourceSites<'_>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<CursorTarget<'a>>, AnalysisError> {
        if let Some(Some(ResolvedTypeTarget::AssociatedType(member))) =
            type_reference_target_at(module.lowered(), sites, table, offset)
        {
            let Some(node) = self.analysis.module_graph().node(member.module()) else {
                return Ok(None);
            };
            let Some(target) = self.analysis.module(node.file) else {
                return Ok(None);
            };
            return Ok(target
                .signature_declarations(cancel)?
                .get(&DeclarationId::Definition(member))
                .cloned()
                .map(CursorTarget::Declaration));
        }
        let hits = cursor_hits(module, names, table, offset, sites, cancel)?;
        let targets = selected_targets(module, &hits, offset, cancel)?;
        let [target] = targets.as_slice() else {
            return Ok(None);
        };
        let target = match target.target {
            ResolvedTarget::Namespace(namespace) => {
                return Ok(Some(CursorTarget::Namespace(namespace)));
            }
            ResolvedTarget::Source(target) => target,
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
        let declaration = if let SourceItem::Variant(id) = target.item {
            declarations.variant(id)
        } else {
            ResolvedName::from_source_item(target.item).and_then(|name| declarations.target(name))
        };
        Ok(declaration.cloned().map(CursorTarget::Declaration))
    }
}
