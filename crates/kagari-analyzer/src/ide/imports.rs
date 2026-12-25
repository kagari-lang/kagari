//! Verified import suggestions over the retained namespace catalog and syntax.

mod layout;

use crate::{AnalyzerQueries, file::SelectedBody, lexical_index::LexicalIndex};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{ResolvedTarget, catalog::LookupResult};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::names::NameNamespace;
use std::collections::{BTreeMap, HashSet};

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

/// Finds items offered through access-checked paths in this exact project view.
/// A lexical shortlist narrows discovery to matching authored files. Semantic
/// identity and access are always determined by the requesting module's catalog.
pub fn suggestions(
    view: &ProjectView,
    source: &SourceFile,
    query: ImportQuery<'_>,
    lexical: Option<&LexicalIndex>,
    cancel: &CancellationToken,
) -> Result<Vec<ImportSuggestion>, AnalysisError> {
    let Some(importer) = view.queries().analysis_at(source.id(), query.span.start) else {
        return Ok(Vec::new());
    };
    let selected = SelectedBody::at(importer, query.span.start, cancel)?;
    let locals = selected
        .as_ref()
        .map(|body| {
            body.queries(cancel)
                .bindings_in_scope(query.span.start, query.span.start)
                .occupied
        })
        .unwrap_or_default();
    suggestions_at(view, importer, source, query, lexical, &locals, cancel)
}

pub(super) fn suggestions_at(
    view: &ProjectView,
    importer: ModuleView<'_>,
    source: &SourceFile,
    query: ImportQuery<'_>,
    lexical: Option<&LexicalIndex>,
    shadowed_names: &HashSet<&str>,
    cancel: &CancellationToken,
) -> Result<Vec<ImportSuggestion>, AnalysisError> {
    let folded = (!query.exact).then(|| query.spelling.to_lowercase());
    let matches = |name: &str| match &folded {
        Some(needle) => name.contains(query.spelling) || name.to_lowercase().contains(needle),
        None => name == query.spelling,
    };
    let shortlist = lexical
        .map(|index| index.matching_files(query.exact.then_some(query.spelling), matches, cancel))
        .transpose()?;
    let mut suggestions = BTreeMap::new();
    for module in view.modules() {
        cancel.check()?;
        if module.identity() == importer.identity()
            || lexical
                .zip(shortlist.as_ref())
                .is_some_and(|(index, files)| {
                    index.covers_origin(module.source())
                        && !files.contains(&module.source().origin_id())
                })
        {
            continue;
        }
        let prefixes = module_prefixes(view, importer.identity(), module.identity());
        if prefixes.is_empty() {
            continue;
        }
        for name in module.names().items.spellings() {
            cancel.check()?;
            if !matches(name) {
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
                let shadowed = shadowed_names.contains(name);
                let names = importer.names();
                let current =
                    names
                        .catalog
                        .lookup_name(&names.items, name, query.namespace, cancel)?;
                let already_bound = !(shadowed && query.namespace == NameNamespace::Value)
                    && matches!(&current, LookupResult::Found(hit)
                        if definition(importer, &hit.target) == Some(&target));
                if already_bound {
                    continue;
                }
                let other = match query.namespace {
                    NameNamespace::Type => NameNamespace::Value,
                    NameNamespace::Value => NameNamespace::Type,
                };
                let conflict = shadowed
                    || occupied(&current)
                    || occupied(
                        &names
                            .catalog
                            .lookup_name(&names.items, name, other, cancel)?,
                    );
                let import = (!conflict)
                    .then(|| layout::insert(importer, source, &path))
                    .flatten()
                    .filter(|edit| independent_insertion(edit.span, source, query));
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

fn occupied(resolution: &LookupResult) -> bool {
    matches!(
        resolution,
        LookupResult::Found(_) | LookupResult::Ambiguous(_) | LookupResult::Unresolved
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
        .and_then(|hit| definition(importer, &hit.target).cloned()))
}

fn definition<'a>(importer: ModuleView<'a>, target: &ResolvedTarget) -> Option<&'a DefinitionId> {
    match target {
        ResolvedTarget::Source(target) => importer.names().catalog.source_definition(target),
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

fn independent_insertion(insertion: Span, source: &SourceFile, query: ImportQuery<'_>) -> bool {
    // A client may extend a completion prefix without requerying. A later
    // column on the same line would move. Exact code actions are versioned.
    insertion.end < query.span.start
        || (query.span.end < insertion.start
            && (query.exact
                || source
                    .text()
                    .get(query.span.end..insertion.start)
                    .is_some_and(|gap| gap.contains('\n'))))
}

/// Sorts and deduplicates safe local import runs in the enclosing module.
pub fn organize(module: ModuleView<'_>, source: &SourceFile) -> Vec<SourceEdit> {
    layout::organize(module, source)
}

pub(super) fn before_item(text: &str, offset: usize, insertion: &str) -> SourceEdit {
    layout::before_item(text, offset, insertion)
}
