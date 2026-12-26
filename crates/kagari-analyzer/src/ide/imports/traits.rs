//! Resolve one visible spelling of a checked receiver interface.

use super::{
    ImportMatcher, ImportRank, SourceEdit, TraitImport, effects::Effects, import_target,
    independent_insertion, layout::Layout, layout_for, leaf::Bindings, needs_refresh,
    paths::Reexports, shared::Owner,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_sema::{
    aggregates::CatalogView,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
};
use kagari_source::source::SourceFile;
use kagari_types::names::NameNamespace;
use std::{collections::HashSet, sync::Arc};

/// Request-local evidence for a receiver. Reject an irrelevant spelling
/// before inspecting re-exports, constructing edits or projecting signatures.
pub(crate) struct MethodImports<'a> {
    view: &'a ProjectView,
    importer: ModuleView<'a>,
    source: &'a SourceFile,
    span: Span,
    matcher: ImportMatcher<'a>,
    layout: Option<Layout<'a>>,
    exports: Reexports<'a>,
    shared: Option<Owner<'a>>,
    effects: Effects<'a>,
    pub(crate) deferred: bool,
    /// Method lookup precedes fields even when bounds subsequently fail.
    pub(crate) claimed: HashSet<String>,
}

impl<'a> MethodImports<'a> {
    pub(crate) fn new(
        view: &'a ProjectView,
        importer: ModuleView<'a>,
        source: &'a SourceFile,
        span: Span,
        prefix: &'a str,
        shared: Option<Owner<'a>>,
    ) -> Self {
        Self {
            view,
            importer,
            source,
            span,
            matcher: ImportMatcher::completion(prefix),
            layout: None,
            exports: Reexports::default(),
            shared,
            effects: Effects::new(view, importer, span),
            deferred: false,
            claimed: HashSet::new(),
        }
    }

    pub(crate) fn rank(&mut self, name: &str) -> Option<ImportRank> {
        self.deferred |= needs_refresh(&self.matcher.needle);
        self.matcher.rank(name)
    }

    pub(crate) fn find(
        &mut self,
        active: &CatalogView<'_>,
        target: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<Vec<Arc<TraitImport>>, Cancelled> {
        if let Some(owner) = self.shared.take() {
            self.exports.shared =
                Some(owner.prefixes(self.source.id(), self.span.start, true, cancel)?);
        }
        let routes = visible_paths(
            self.view,
            self.importer,
            target,
            &mut self.exports,
            active,
            cancel,
        )?;
        if routes.is_empty() {
            return Ok(Vec::new());
        }
        match self
            .effects
            .trait_safe(target, active, &[self.importer], cancel)
        {
            Ok(true) => {}
            Err(AnalysisError::Cancelled) => return Err(Cancelled),
            // An unavailable body cannot prove an automatic edit safe.
            Ok(false) | Err(_) => return Ok(Vec::new()),
        }
        let layout = layout_for(&mut self.layout, self.importer, self.source, cancel)?;
        let mut imports = Vec::new();
        for (path, bindings) in routes {
            cancel.check()?;
            let anonymous = format!("{path} as _");
            let stable =
                |edit: &SourceEdit| independent_insertion(edit.span, self.source, self.span, false);
            if let Some(edit) = layout
                .grouped(&anonymous)
                .filter(stable)
                .or_else(|| layout.standalone(&anonymous).filter(stable))
            {
                imports.push(Arc::new(TraitImport {
                    target: target.clone(),
                    path,
                    edit,
                    bindings,
                }));
            }
        }
        Ok(imports)
    }
}

fn visible_paths<'a>(
    view: &'a ProjectView,
    importer: ModuleView<'_>,
    target: &DefinitionId,
    exports: &mut Reexports<'a>,
    active: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<(String, Bindings)>, Cancelled> {
    let Some(name) = target.name() else {
        return Ok(Vec::new());
    };
    let mut paths = Vec::new();
    let mut consider = |prefixes: &[String], spelling: &str| -> Result<(), Cancelled> {
        for prefix in prefixes {
            cancel.check()?;
            let path = format!("{prefix}::{spelling}");
            if let Some(resolved) =
                import_target(view, importer, &path, &[NameNamespace::Type], cancel)?
                && &resolved.target == target
                && let Some(bindings) = resolved.bindings
            {
                paths.push((path, bindings));
            }
        }
        Ok(())
    };
    consider(
        exports.method_prefixes(view, importer, target.module(), active, cancel)?,
        name,
    )?;
    for (reader, spelling) in exports.trait_aliases(view, target, active, cancel)? {
        cancel.check()?;
        if reader != importer.identity() {
            consider(
                exports.method_prefixes(view, importer, reader, active, cancel)?,
                spelling,
            )?;
        }
    }
    paths.sort_unstable_by(|a, b| (a.0.len(), &a.0).cmp(&(b.0.len(), &b.0)));
    paths.dedup();
    Ok(paths)
}
