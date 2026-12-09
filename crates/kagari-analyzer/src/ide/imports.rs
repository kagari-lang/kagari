//! Verified import suggestions over the retained namespace catalog and syntax.

mod layout;

use crate::{AnalyzerQueries, file::FileQueries, lexical_index::LexicalIndex};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{ResolvedTarget, scope::NameResolution};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
};
use kagari_types::names::NameNamespace;
use std::collections::{BTreeMap, BTreeSet};

/// A replacement in the captured physical document, in UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEdit {
    pub span: Span,
    pub text: String,
}

/// One reachable canonical item and the edits needed to refer to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSuggestion {
    pub label: String,
    pub path: String,
    pub target: DefinitionId,
    pub origin: FileSpan,
    pub replacement: String,
    pub import: Option<SourceEdit>,
}

/// The replacement site and namespace selected by the editor query.
#[derive(Debug, Clone, Copy)]
pub struct ImportQuery<'a> {
    pub span: Span,
    pub spelling: &'a str,
    pub namespace: NameNamespace,
    pub exact: bool,
}

/// Includes both authored name matches and glob import owners that can re-export them.
pub fn candidate_files(index: &LexicalIndex, prefix: &str) -> BTreeSet<FileId> {
    index
        .files_with_prefix(prefix)
        .chain(index.glob_files())
        .collect()
}

/// Finds items offered through access-checked paths in this exact project view.
/// A lexical shortlist narrows discovery to matching authored files. Semantic
/// identity and access are always determined by the requesting module's catalog.
pub fn suggestions(
    view: &ProjectView,
    source: &SourceFile,
    query: ImportQuery<'_>,
    files: Option<&BTreeSet<FileId>>,
    cancel: &CancellationToken,
) -> Result<Vec<ImportSuggestion>, AnalysisError> {
    let Some(importer) = view.queries().analysis_at(source.id(), query.span.start) else {
        return Ok(Vec::new());
    };
    let scoped = FileQueries::new(importer, cancel)?;
    let locals = scoped.visible_bindings(query.span.start);
    let mut suggestions = BTreeMap::new();
    for module in view.modules() {
        cancel.check()?;
        if module.identity() == importer.identity()
            || module.source().name().starts_with("kagari-core:")
            || module.source().name().starts_with("kagari-std:")
            || files.is_some_and(|files| !files.contains(&module.source().origin_id()))
        {
            continue;
        }
        let prefixes = module_prefixes(view, importer.identity(), module.identity());
        for name in module.names().items.spellings() {
            cancel.check()?;
            if (query.exact && name != query.spelling)
                || (!query.exact && !name.starts_with(query.spelling))
            {
                continue;
            }
            if module
                .names()
                .items
                .entry(name, query.namespace)
                .is_none_or(|entry| entry.strong.is_empty() && entry.globs.is_empty())
            {
                continue;
            }
            for prefix in &prefixes {
                let path = format!("{prefix}::{name}");
                let Some(target) = resolve(importer, &path, query.namespace, cancel)? else {
                    continue;
                };
                let label = name.to_owned();
                if suggestions.contains_key(&(label.clone(), target.clone())) {
                    continue;
                }
                let Some(origin) = view
                    .declaration(&DeclarationId::Definition(target.clone()))
                    .map(|declaration| declaration.origin)
                else {
                    continue;
                };
                let current = importer.names().items.lookup(name, query.namespace);
                let already_bound = current.is_some_and(|resolution| {
                    resolution
                        .target()
                        .and_then(|target| definition(importer, target))
                        == Some(target.clone())
                });
                if already_bound {
                    continue;
                }
                let conflict = locals
                    .iter()
                    .any(|binding| binding.declaration.name == name)
                    || [NameNamespace::Type, NameNamespace::Value]
                        .into_iter()
                        .any(|category| occupied(importer, name, category));
                let import = (!conflict)
                    .then(|| layout::insert(importer, source, &path))
                    .flatten()
                    .filter(|edit| disjoint(edit.span, query.span));
                let replacement = if import.is_some() { &label } else { &path }.clone();
                suggestions.insert(
                    (label.clone(), target.clone()),
                    ImportSuggestion {
                        label,
                        path,
                        target,
                        origin,
                        replacement,
                        import,
                    },
                );
            }
        }
    }
    Ok(suggestions.into_values().collect())
}

fn occupied(module: ModuleView<'_>, name: &str, namespace: NameNamespace) -> bool {
    matches!(
        module.names().items.lookup(name, namespace),
        Some(NameResolution::Unique(_) | NameResolution::Ambiguous | NameResolution::Unresolved)
    )
}

pub(super) fn resolve(
    importer: ModuleView<'_>,
    name: &str,
    namespace: NameNamespace,
    cancel: &CancellationToken,
) -> Result<Option<DefinitionId>, AnalysisError> {
    let names = importer.names();
    Ok(names
        .catalog
        .lookup_name(&names.items, name, namespace, cancel)?
        .hit()
        .and_then(|hit| definition(importer, hit.target)))
}

fn definition(importer: ModuleView<'_>, target: ResolvedTarget) -> Option<DefinitionId> {
    match target {
        ResolvedTarget::Source(target) => {
            importer.names().catalog.source_definition(&target).cloned()
        }
        ResolvedTarget::Namespace(_) => None,
    }
}

pub(super) fn module_prefixes(
    view: &ProjectView,
    importer: &ModuleIdentity,
    target: &ModuleIdentity,
) -> Vec<String> {
    let roots: Vec<_> = if importer.package() == target.package() {
        vec!["crate"]
    } else {
        view.physical_sources()
            .packages()
            .scope(importer.package())
            .into_iter()
            .flat_map(|scope| &scope.dependency_aliases)
            .filter(|(_, package)| *package == target.package())
            .map(|(alias, _)| alias.as_str())
            .collect()
    };
    roots
        .into_iter()
        .map(|root| {
            let mut path = root.to_owned();
            for segment in target.segments() {
                path.push_str("::");
                path.push_str(segment);
            }
            path
        })
        .collect()
}

fn disjoint(insertion: Span, replacement: Span) -> bool {
    insertion.end < replacement.start || replacement.end < insertion.start
}

/// Sorts and deduplicates safe local import runs in the enclosing module.
pub fn organize(module: ModuleView<'_>, source: &SourceFile) -> Vec<SourceEdit> {
    layout::organize(module, source)
}

pub(super) fn before_item(text: &str, offset: usize, insertion: &str) -> SourceEdit {
    layout::before_item(text, offset, insertion)
}
