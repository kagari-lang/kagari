//! Verified import suggestions over the retained namespace catalog and syntax.

pub(super) mod conflicts;
mod effects;
mod layout;
pub mod leaf;
mod paths;
pub mod shared;
pub(crate) mod traits;

use self::{
    conflicts::NamedImports,
    effects::Effects,
    layout::Layout,
    leaf::{Bindings, Leaf},
    paths::Reexports,
};
use crate::{AnalyzerQueries, file::SelectedBody, lexical_index::LexicalIndex};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{ResolvedTarget, catalog::LookupResult};
use kagari_sema::{
    aggregates::AggregateCatalog,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    types::{NamedGenericParam, TypeSubstitution},
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_syntax::ast::{borrow::Ast, expr::CallExpr};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet, btree_map::Entry},
    slice,
};

/// A replacement in the captured physical document, in UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEdit {
    pub span: Span,
    pub text: String,
}

/// One reachable canonical item and the edits needed to refer to it.
/// For member completion, `target`, `origin` and `path` identify the imported
/// owner, while `label`, `rank` and `replacement` refer to the edited member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSuggestion {
    pub label: String,
    pub path: String,
    pub target: DefinitionId,
    /// True only for a selected Value constructor, not its same-ID Type.
    pub unit_constructor: bool,
    pub origin: FileSpan,
    pub replacement: String,
    pub import: Option<SourceEdit>,
    pub rank: ImportRank,
    pub bindings: Option<Bindings>,
}

impl ImportSuggestion {
    /// Only a checked import route may consult a not-yet-participating owner.
    /// This changes the implementation index, never the caller's visibility.
    pub(super) fn member_catalog(
        &self,
        view: &ProjectView,
        importer: ModuleView<'_>,
        cancel: &CancellationToken,
    ) -> Result<AggregateCatalog, AnalysisError> {
        let active = importer.aggregates(cancel)?;
        let owner = self.target.module();
        if !active.scope(cancel)?.includes_module(owner)
            && let Some(provider) = view.module_by_identity(owner)
        {
            return provider.aggregates(cancel);
        }
        Ok(active)
    }

    pub(super) fn sort(items: &mut [Self]) {
        items.sort_unstable_by(|a, b| {
            (a.rank, &a.label, &a.path, &a.target).cmp(&(b.rank, &b.label, &b.path, &b.target))
        });
    }
}

/// A method-only import never introduces a type or value binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitImport {
    pub target: DefinitionId,
    pub path: String,
    pub edit: SourceEdit,
    bindings: Bindings,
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
    pub(super) fn exact(name: &'a str) -> Self {
        Self {
            needle: Cow::Borrowed(name),
            exact: true,
        }
    }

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

/// A closed list fixes its own arity, even when the other list is still open.
#[derive(Clone, Copy)]
pub(super) struct CallArity {
    values: Option<usize>,
    types: Option<usize>,
}

impl CallArity {
    pub(super) fn of(call: Ast<'_, CallExpr>) -> Self {
        let values = call
            .data()
            .close
            .as_ref()
            .map(|_| call.data().arguments.entries.len());
        let types = call.generic_args().and_then(|args| {
            args.data()
                .close
                .as_ref()
                .map(|_| args.data().arguments.entries.len())
        });
        Self { values, types }
    }

    pub(super) fn accepts(self, values: usize, types: usize) -> bool {
        self.values.is_none_or(|n| n == values) && self.types.is_none_or(|n| n != 0 && n == types)
    }

    pub(super) fn accepts_method(
        self,
        values: usize,
        parameters: &[NamedGenericParam],
        alias: Option<&TypeSubstitution>,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        // Only a concrete alias supplies the impl's owner arguments at this call.
        let mut types = parameters.len();
        if self.types.is_some()
            && let Some(supplied) = alias
        {
            for parameter in parameters {
                cancel.check()?;
                if supplied.contains_key(parameter) {
                    types -= 1;
                }
            }
        }
        Ok(self.accepts(values, types))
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

/// Discovery inputs for a single owner, including its shared route search.
#[derive(Default)]
pub struct Search<'a> {
    pub lexical: Option<&'a LexicalIndex>,
    pub shared: Option<shared::Owner<'a>>,
}

/// Finds items offered through access-checked paths in this exact project view.
/// A lexical shortlist narrows discovery to matching authored files. Semantic
/// identity and access are always determined by the requesting module's catalog.
pub fn suggestions(
    view: &ProjectView,
    source: &SourceFile,
    query: ImportQuery<'_>,
    search: Search<'_>,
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
    // An invalid explicit application can still have a valid local head.
    // A repair must not redirect it to an unrelated qualified value.
    if query.exact && query.namespace == NameNamespace::Value && locals.contains(query.spelling) {
        return Ok(Vec::new());
    }
    suggestions_at(
        view,
        importer,
        source,
        query,
        search,
        Scope::Single(&locals),
        cancel,
    )
}

pub(super) enum Scope<'a> {
    Single(&'a HashSet<&'a str>),
    /// Prefer the value when one leaf supplies both a value and a qualifier.
    Expression(&'a HashSet<&'a str>),
    /// Resolve the owner as an expression path for associated-item lookup.
    /// An exact qualifier is already written and cannot itself be replaced.
    Qualifier(&'a HashSet<&'a str>),
}

pub(super) fn suggestions_at(
    view: &ProjectView,
    importer: ModuleView<'_>,
    source: &SourceFile,
    query: ImportQuery<'_>,
    search: Search<'_>,
    scope: Scope<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<ImportSuggestion>, AnalysisError> {
    let shadowed_names = match scope {
        Scope::Single(names) | Scope::Expression(names) | Scope::Qualifier(names) => names,
    };
    let namespaces = if matches!(scope, Scope::Expression(_)) {
        &[NameNamespace::Value, NameNamespace::Type][..]
    } else {
        slice::from_ref(&query.namespace)
    };
    let qualifier = matches!(scope, Scope::Qualifier(_));
    let matcher = if query.exact {
        ImportMatcher::exact(query.spelling)
    } else {
        ImportMatcher::completion(query.spelling)
    };
    let Search {
        lexical,
        mut shared,
    } = search;
    // Exact matching of a written owner is still a live completion edit.
    let versioned = query.exact && !qualifier;
    let retain_routes = shared.is_some() || versioned;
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
    let mut retained = BTreeMap::<_, ImportSuggestion>::new();
    let mut effects = Effects::new(view, importer, query.span);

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
            if !namespaces.iter().any(|&ns| {
                module
                    .names()
                    .items
                    .entry(name, ns)
                    .is_some_and(|entry| !entry.strong.is_empty() || !entry.globs.is_empty())
            }) {
                continue;
            }
            if let Some(owner) = shared.take() {
                exports.shared =
                    Some(owner.prefixes(source.id(), query.span.start, false, cancel)?);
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
                    resolved,
                    bindings,
                    trait_id,
                    pattern_constructor,
                }) = import_target(view, importer, &path, namespaces, cancel)?
                else {
                    continue;
                };
                let label = name.to_owned();
                if !effects.package_safe(&path, module.identity(), cancel)? {
                    continue;
                }
                let Some(origin) = view
                    .declaration(&DeclarationId::Definition(target.clone()))
                    .map(|declaration| declaration.origin)
                else {
                    continue;
                };
                let namespace = resolved.namespace();
                let shadowed = shadowed_names.contains(name);
                let names = importer.names();
                let current = names
                    .catalog
                    .lookup_name(&names.items, name, namespace, cancel)?;
                let already_bound = !shadowed
                    && matches!(&current, LookupResult::Found(hit)
                        if definition(importer, &hit.target) == Some(&target));
                if already_bound {
                    continue;
                }
                let other = other_namespace(namespace);
                let conflict = shadowed
                    || occupied(&current)
                    || occupied(
                        &names
                            .catalog
                            .lookup_name(&names.items, name, other, cancel)?,
                    );
                let can_insert = if conflict || bindings.is_none() {
                    false
                } else {
                    let checks = NamedImports::prepare(
                        &mut private_imports,
                        view,
                        importer,
                        Visibility::Private,
                        cancel,
                    )?;
                    !checks.captures(name, pattern_constructor, cancel)?
                        && match trait_id {
                            Some(id) => effects.trait_safe(
                                &id,
                                &view.aggregates(cancel)?.scope(cancel)?,
                                checks.scopes().unwrap_or_default(),
                                cancel,
                            )?,
                            None => true,
                        }
                };
                let import = if !can_insert {
                    None
                } else {
                    let layout = layout_for(&mut layout, importer, source, cancel)?;
                    layout
                        .grouped(&path)
                        .or_else(|| layout.standalone(&path))
                        .filter(|edit| {
                            independent_insertion(edit.span, source, query.span, versioned)
                        })
                };
                if qualifier && query.exact && import.is_none() {
                    continue;
                }
                // A written expression path starts in local scope. An absolute
                // import can still work when that package alias is shadowed.
                if (import.is_none() || qualifier)
                    && resolve(importer, &path, namespace, cancel)?.as_ref() != Some(&target)
                {
                    continue;
                }
                let replacement = if import.is_some() { &label } else { &path }.clone();
                // A single view is already an intersection. All routes for
                // this identity project the same signature; retain its first
                // stable path without keeping every facade alive.
                let key = (
                    label.clone(),
                    target.clone(),
                    retain_routes.then(|| path.clone()),
                );
                let suggestion = ImportSuggestion {
                    label,
                    path,
                    target,
                    unit_constructor: matches!(resolved, ResolvedTarget::UnitConstructor(_)),
                    origin,
                    replacement,
                    bindings: import.as_ref().and(bindings),
                    import,
                    rank,
                };
                match retained.entry(key) {
                    Entry::Vacant(slot) => {
                        slot.insert(suggestion);
                    }
                    Entry::Occupied(mut slot) if suggestion.path < slot.get().path => {
                        slot.insert(suggestion);
                    }
                    Entry::Occupied(_) => {}
                }
            }
        }
    }

    let mut suggestions: Vec<_> = retained.into_values().collect();
    ImportSuggestion::sort(&mut suggestions);

    Ok(suggestions)
}

struct ImportTarget {
    target: DefinitionId,
    resolved: ResolvedTarget,
    bindings: Option<Bindings>,
    trait_id: Option<DefinitionId>,
    pattern_constructor: bool,
}

/// A use leaf checks both namespaces, including for an anonymous alias.
/// An inaccessible sibling can forbid importing an otherwise visible target.
fn import_target(
    view: &ProjectView,
    importer: ModuleView<'_>,
    path: &str,
    namespaces: &[NameNamespace],
    cancel: &CancellationToken,
) -> Result<Option<ImportTarget>, Cancelled> {
    let parts: Vec<_> = path.split("::").collect();
    let Some(leaf) = Leaf::lookup(importer, &parts, None, cancel)? else {
        return Ok(None);
    };
    let Some((resolved, target)) = namespaces.iter().find_map(|&ns| {
        let resolved = leaf.hit(ns)?.target;
        Some((resolved, definition(importer, &resolved)?))
    }) else {
        return Ok(None);
    };

    let trait_id = leaf
        .hit(NameNamespace::Type)
        .and_then(|hit| definition(importer, &hit.target))
        .filter(|id| id.kind() == Some(DefinitionKind::Trait))
        .cloned();
    Ok(Some(ImportTarget {
        target: target.clone(),
        resolved,
        bindings: leaf.bindings(view, importer, Visibility::Private),
        trait_id,
        pattern_constructor: leaf.pattern_constructor(),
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
        ResolvedTarget::Source(target) | ResolvedTarget::UnitConstructor(target) => {
            importer.names().catalog.source_definition(target)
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

fn independent_insertion(
    insertion: Span,
    source: &SourceFile,
    span: Span,
    versioned: bool,
) -> bool {
    // A client may extend a completion prefix without requerying. A later
    // column on the same line would move. Exact code actions are versioned.
    insertion.end < span.start
        || (span.end < insertion.start
            && (versioned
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
