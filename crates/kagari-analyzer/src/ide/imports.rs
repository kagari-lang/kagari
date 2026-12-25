//! Verified import suggestions over the retained namespace catalog and syntax.

pub(super) mod conflicts;
mod layout;
mod paths;
pub(crate) mod traits;

use self::{conflicts::PrivateImports, layout::Layout, paths::Reexports};
use crate::{AnalyzerQueries, file::SelectedBody, lexical_index::LexicalIndex};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{
    ResolvedTarget,
    catalog::{LookupContext, LookupResult},
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::names::NameNamespace;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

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
    pub rank: ImportRank,
}

/// A method-only import never introduces a type or value binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitImport {
    pub target: DefinitionId,
    pub path: String,
    pub edit: SourceEdit,
}

/// Ordered match classes for auto-imports after semantic agreement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImportRank {
    Exact,
    Prefix,
    Substring,
    /// Byte offset just past the earliest ordered match.
    Subsequence(usize),
}

/// A two-character query can miss a name that the next character reveals.
/// Kagari identifiers are ASCII, so byte count is character count here.
pub(super) fn needs_refresh(prefix: &str) -> bool {
    prefix.len() < 3
}

/// Use one predicate for the postings shortlist and visible declarations.
pub(super) struct ImportMatcher<'a> {
    needle: Cow<'a, str>,
    exact: bool,
}

impl<'a> ImportMatcher<'a> {
    pub(super) fn completion(prefix: &'a str) -> Self {
        Self {
            needle: fold(prefix),
            exact: false,
        }
    }

    pub(super) fn rank(&self, name: &str) -> Option<ImportRank> {
        let needle = self.needle.as_ref();
        if self.exact {
            return (needle == name).then_some(ImportRank::Exact);
        }
        if name.len() < needle.len() {
            return None;
        }
        let text = fold(name);
        if text == needle {
            return Some(ImportRank::Exact);
        }
        if text.starts_with(needle) {
            return Some(ImportRank::Prefix);
        }
        if text.contains(needle) {
            return Some(ImportRank::Substring);
        }
        if needs_refresh(needle) {
            return None;
        }
        let mut remaining = text.bytes();
        needle
            .bytes()
            .all(|b| remaining.any(|next| next == b))
            .then(|| ImportRank::Subsequence(text.len() - remaining.len()))
    }
}

fn fold(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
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
    let matcher = if query.exact {
        ImportMatcher {
            needle: Cow::Borrowed(query.spelling),
            exact: true,
        }
    } else {
        ImportMatcher::completion(query.spelling)
    };
    let shortlist = lexical
        .map(|index| {
            index.matching_files(
                query.exact.then_some(query.spelling),
                |name| matcher.rank(name).is_some(),
                cancel,
            )
        })
        .transpose()?;
    let mut layout = None;
    let mut private_imports = None;
    let mut suggestions = BTreeMap::new();
    let mut exports = Reexports::default();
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
        let mut prefixes = None;
        for name in module.names().items.spellings() {
            cancel.check()?;
            let Some(rank) = matcher.rank(name) else {
                continue;
            };
            if module
                .names()
                .items
                .entry(name, query.namespace)
                .is_none_or(|entry| entry.strong.is_empty() && entry.globs.is_empty())
            {
                continue;
            }
            let paths = match &mut prefixes {
                Some(paths) => paths,
                None => prefixes.insert(exports.find_paths(
                    view,
                    importer,
                    module.identity(),
                    None,
                    cancel,
                )?),
            };
            for prefix in paths.iter() {
                let path = format!("{prefix}::{name}");
                let Some(ImportTarget {
                    target,
                    importable,
                    variant,
                }) = import_target(importer, &path, query.namespace, cancel)?
                else {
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
                let already_bound = !shadowed
                    && matches!(&current, LookupResult::Found(hit)
                        if definition(importer, &hit.target) == Some(&target));
                if already_bound {
                    continue;
                }
                let other = other_namespace(query.namespace);
                let conflict = shadowed
                    || occupied(&current)
                    || occupied(
                        &names
                            .catalog
                            .lookup_name(&names.items, name, other, cancel)?,
                    );
                let can_insert = if conflict || !importable {
                    false
                } else {
                    let checks = match &mut private_imports {
                        Some(checks) => checks,
                        None => {
                            private_imports.insert(PrivateImports::new(view, importer, cancel)?)
                        }
                    };
                    !checks.captures(name, variant, cancel)?
                };
                let import = if !can_insert {
                    None
                } else {
                    let layout = layout_for(&mut layout, importer, source, cancel)?;
                    layout
                        .grouped(&path)
                        .or_else(|| layout.standalone(&path))
                        .filter(|edit| {
                            independent_insertion(edit.span, source, query.span, query.exact)
                        })
                };
                // A written expression path starts in local scope. An absolute
                // import can still work when that package alias is shadowed.
                if import.is_none()
                    && resolve(importer, &path, query.namespace, cancel)?.as_ref() != Some(&target)
                {
                    continue;
                }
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
                        rank,
                    },
                );
            }
        }
    }
    Ok(suggestions.into_values().collect())
}

struct ImportTarget {
    target: DefinitionId,
    importable: bool,
    variant: bool,
}

/// A use leaf checks both namespaces, including for an anonymous alias.
/// An inaccessible sibling can forbid importing an otherwise visible target.
fn import_target(
    importer: ModuleView<'_>,
    path: &str,
    namespace: NameNamespace,
    cancel: &CancellationToken,
) -> Result<Option<ImportTarget>, Cancelled> {
    let names = importer.names();
    let Some(unit) = names.items.source_unit() else {
        return Ok(None);
    };
    let parts: Vec<_> = path.split("::").collect();
    let lookup = |ns| {
        names
            .catalog
            .absolute(&LookupContext::new(unit), &parts, ns, cancel)
    };
    let Some(target) = lookup(namespace)?
        .hit()
        .and_then(|hit| definition(importer, &hit.target).cloned())
    else {
        return Ok(None);
    };
    let other = lookup(other_namespace(namespace))?;
    let importable = matches!(other, LookupResult::Found(_) | LookupResult::Missing);
    let variant = target.kind() == Some(DefinitionKind::Variant)
        || other
            .hit()
            .and_then(|hit| definition(importer, &hit.target))
            .is_some_and(|id| id.kind() == Some(DefinitionKind::Variant));
    Ok(Some(ImportTarget {
        target,
        importable,
        variant,
    }))
}

fn other_namespace(namespace: NameNamespace) -> NameNamespace {
    match namespace {
        NameNamespace::Type => NameNamespace::Value,
        NameNamespace::Value => NameNamespace::Type,
    }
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

fn layout_for<'s, 'a>(
    slot: &'s mut Option<Layout<'a>>,
    module: ModuleView<'_>,
    source: &'a SourceFile,
    cancel: &CancellationToken,
) -> Result<&'s Layout<'a>, Cancelled> {
    Ok(match slot {
        Some(layout) => layout,
        None => slot.insert(Layout::collect(module, source, cancel)?),
    })
}

fn independent_insertion(insertion: Span, source: &SourceFile, span: Span, exact: bool) -> bool {
    // A client may extend a completion prefix without requerying. A later
    // column on the same line would move. Exact code actions are versioned.
    insertion.end < span.start
        || (span.end < insertion.start
            && (exact
                || source
                    .text()
                    .get(span.end..insertion.start)
                    .is_some_and(|gap| gap.contains('\n'))))
}

/// Sorts and deduplicates safe local import runs in the enclosing module.
pub fn organize(module: ModuleView<'_>, source: &SourceFile) -> Vec<SourceEdit> {
    layout::organize(module, source)
}

pub(super) fn before_item(text: &str, offset: usize, insertion: &str) -> SourceEdit {
    layout::before_item(text, offset, insertion)
}
