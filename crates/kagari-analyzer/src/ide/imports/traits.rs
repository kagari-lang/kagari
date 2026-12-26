//! Resolve one visible spelling of a checked receiver interface.

use super::{
    ImportMatcher, ImportRank, SourceEdit, TraitImport, import_target, independent_insertion,
    layout::Layout, layout_for, needs_refresh, paths::Reexports,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_sema::{
    aggregates::CatalogView,
    db::{ModuleView, ProjectView},
};
use kagari_source::source::SourceFile;
use kagari_types::names::NameNamespace;
use std::sync::Arc;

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
    pub(crate) deferred: bool,
}

impl<'a> MethodImports<'a> {
    pub(crate) fn new(
        view: &'a ProjectView,
        importer: ModuleView<'a>,
        source: &'a SourceFile,
        span: Span,
        prefix: &'a str,
    ) -> Self {
        Self {
            view,
            importer,
            source,
            span,
            matcher: ImportMatcher::completion(prefix),
            layout: None,
            exports: Reexports::default(),
            deferred: false,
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
    ) -> Result<Option<Arc<TraitImport>>, Cancelled> {
        let Some(path) = visible_path(
            self.view,
            self.importer,
            target,
            &mut self.exports,
            active,
            cancel,
        )?
        else {
            return Ok(None);
        };
        let layout = layout_for(&mut self.layout, self.importer, self.source, cancel)?;
        let anonymous = format!("{path} as _");
        let stable =
            |edit: &SourceEdit| independent_insertion(edit.span, self.source, self.span, false);
        let Some(edit) = layout
            .grouped(&anonymous)
            .filter(stable)
            .or_else(|| layout.standalone(&anonymous).filter(stable))
        else {
            return Ok(None);
        };
        Ok(Some(Arc::new(TraitImport {
            target: target.clone(),
            path,
            edit,
        })))
    }
}

fn visible_path<'a>(
    view: &'a ProjectView,
    importer: ModuleView<'_>,
    target: &DefinitionId,
    exports: &mut Reexports<'a>,
    active: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Result<Option<String>, Cancelled> {
    let Some(name) = target.name() else {
        return Ok(None);
    };
    let mut best = None::<String>;
    let mut consider = |prefixes: &[String], spelling: &str| -> Result<bool, Cancelled> {
        let mut found = false;
        for prefix in prefixes {
            cancel.check()?;
            let path = format!("{prefix}::{spelling}");
            if best
                .as_ref()
                .is_some_and(|prior| (prior.len(), prior) <= (path.len(), &path))
            {
                continue;
            }
            if let Some(resolved) = import_target(importer, &path, NameNamespace::Type, cancel)?
                && resolved.importable
                && &resolved.target == target
            {
                best = Some(path);
                found = true;
            }
        }
        Ok(found)
    };
    if consider(
        exports.method_prefixes(view, importer, target.module(), active, cancel)?,
        name,
    )? {
        return Ok(best);
    }
    for (reader, spelling) in exports.trait_aliases(view, target, active, cancel)? {
        cancel.check()?;
        if reader != importer.identity() {
            consider(
                exports.method_prefixes(view, importer, reader, active, cancel)?,
                spelling,
            )?;
        }
    }
    Ok(best)
}
