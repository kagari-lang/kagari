//! Workspace symbol search over the retained lexical index.

use crate::{handlers::symbols::symbol_kind, language, library};
use kagari_analyzer::{
    lexical_index::{LexicalIndex, OutlineEntry},
    workspace::discovery::CommittedProjectGraph,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_core_source::packaged_modules;
use kagari_source::{identity::FileId, source::SourceFile, source_database::SourceSnapshot};
use kagari_std_source::profile::Profile;
use lsp_types::{Location, SymbolInformation};
use serde_json::{Value, to_value};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    sync::Arc,
};

const MAX_RESULTS: usize = 200;

pub(crate) struct WorkspaceSymbolWork {
    pub(crate) query: String,
    pub(crate) sources: SourceSnapshot,
    pub(crate) index: Arc<LexicalIndex>,
    pub(crate) roots: Vec<Arc<CommittedProjectGraph>>,
    pub(crate) open: BTreeSet<FileId>,
    pub(crate) rootless: bool,
}

impl WorkspaceSymbolWork {
    pub(crate) fn run(self, cancel: &CancellationToken) -> Result<Value, String> {
        let query = Query::parse(&self.query);
        let active = self.bindings(&query, cancel)?;
        let mut matches = BinaryHeap::with_capacity(MAX_RESULTS);
        for (name, entries) in self.index.declarations() {
            check_cancel(cancel)?;
            let Some(score) = fuzzy_score(name, &query.name) else {
                continue;
            };
            for entry in entries {
                check_cancel(cancel)?;
                let Some(bindings) = active.get(&entry.file) else {
                    continue;
                };
                let Some(source) = self.sources.file(entry.file) else {
                    continue;
                };
                // One physical range is one result even when it is a member
                // of several packages. Restrict the choice to matching owners.
                if let Some(binding) = bindings
                    .iter()
                    .copied()
                    .filter(|binding| binding.matches(&query.path, entry))
                    .min()
                {
                    offer(&mut matches, score, source, entry, binding);
                }
            }
        }

        // A blank picker is for the project. A nonempty search can fill
        // remaining slots with declarations from the selected libraries.
        if !self.query.trim().is_empty() && matches.len() < MAX_RESULTS {
            for id in self.libraries() {
                check_cancel(cancel)?;
                let (source, outline) =
                    library::outline(id, cancel).map_err(|_| "workspace symbols cancelled")?;
                let module = source.module_identity();
                let Some(package) = library::package_alias(id, module.package()) else {
                    continue;
                };
                let binding = Binding {
                    tier: Tier::Library,
                    module: Some((package, module)),
                    alias: false,
                };
                for entry in outline {
                    check_cancel(cancel)?;
                    // Keep broad subsequence matches in the project. A short
                    // unqualified query should not open unrelated library files.
                    if let Some(score) = fuzzy_score(&entry.name, &query.name)
                        && (!query.path.is_empty() || score.0 <= 1)
                        && binding.matches(&query.path, entry)
                    {
                        offer(&mut matches, score, source, entry, binding);
                    }
                }
            }
        }
        project(matches, cancel)
    }

    fn bindings<'a>(
        &'a self,
        query: &Query<'_>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<FileId, Vec<Binding<'a>>>, String> {
        let mut active = BTreeMap::<_, Vec<_>>::new();
        for root in &self.roots {
            let aliases = query
                .path
                .first()
                .into_iter()
                .flat_map(|name| root.alias_targets(name))
                .collect::<BTreeSet<_>>();
            for id in root.bound_files() {
                check_cancel(cancel)?;
                let bindings = active.entry(id).or_default();
                for (name, module, member) in root.authored_modules(id) {
                    bindings.push(Binding {
                        tier: if member {
                            Tier::Workspace
                        } else {
                            Tier::Dependency
                        },
                        module: Some((name, module)),
                        alias: aliases.contains(module.package()),
                    });
                }
            }
        }
        for &id in &self.open {
            check_cancel(cancel)?;
            // Opening a dependency does not change its membership.
            active.entry(id).or_insert_with(|| {
                vec![Binding {
                    tier: Tier::Workspace,
                    module: None,
                    alias: false,
                }]
            });
        }
        Ok(active)
    }

    fn libraries(&self) -> BTreeSet<FileId> {
        let mut files = packaged_modules()
            .iter()
            .map(|file| file.id())
            .collect::<BTreeSet<_>>();
        let profiles = self
            .roots
            .iter()
            .flat_map(|root| root.std_profiles())
            .chain(self.rootless.then(Profile::default));
        for profile in profiles {
            files.extend(profile.documents().map(|file| file.id()));
        }
        files
    }
}

struct Query<'a> {
    path: Vec<&'a str>,
    name: String,
}

impl<'a> Query<'a> {
    fn parse(text: &'a str) -> Self {
        let mut path: Vec<_> = text.trim().split("::").collect();
        let name = path.pop().unwrap_or_default().to_lowercase();
        Self { path, name }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Workspace,
    Dependency,
    Library,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Binding<'a> {
    tier: Tier,
    module: Option<(&'a str, &'a ModuleIdentity)>,
    alias: bool,
}

impl<'a> Binding<'a> {
    // Match the authored declaration path, including a qualified impl
    // receiver. Resolve only explicit relative components here. An import
    // or an implicit binding requires the semantic name resolver.
    fn path(self, entry: &'a OutlineEntry) -> Vec<&'a str> {
        let mut parts = self
            .module
            .map_or_else(Vec::new, |(_, module)| module.segments().collect());
        for component in entry.container.iter() {
            match component.as_ref() {
                "crate" => parts.clear(),
                "self" => {}
                "super" => {
                    parts.pop();
                }
                name => parts.push(name),
            }
        }
        parts
    }

    fn matches(self, path: &[&str], entry: &'a OutlineEntry) -> bool {
        if path.is_empty() {
            return true;
        }
        let parts = self.path(entry);
        if path.len() > parts.len()
            && !(path.len() == parts.len() + 1
                && self.module.is_some_and(|(package, _)| {
                    self.alias || package.eq_ignore_ascii_case(path[0])
                }))
        {
            return false;
        }
        path.iter()
            .rev()
            .zip(parts.iter().rev())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }

    fn container(self, entry: &'a OutlineEntry) -> Option<String> {
        let mut parts = self.path(entry);
        if let Some((package, _)) = self.module {
            parts.insert(0, package);
        }
        (!parts.is_empty()).then(|| parts.join("::"))
    }
}

fn offer<'a>(
    matches: &mut BinaryHeap<RankedEntry<'a>>,
    score: (u8, usize),
    source: &'a SourceFile,
    entry: &'a OutlineEntry,
    binding: Binding<'a>,
) {
    let rank = (
        binding.tier,
        score,
        entry.name.as_ref(),
        source.name(),
        entry.span.start,
    );
    let candidate = RankedEntry {
        rank,
        entry,
        source,
        binding,
    };
    if matches.len() < MAX_RESULTS {
        matches.push(candidate);
    } else if matches.peek().is_some_and(|worst| &candidate < worst) {
        *matches.peek_mut().expect("result heap is full") = candidate;
    }
}

fn project(
    matches: BinaryHeap<RankedEntry<'_>>,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let mut result = Vec::with_capacity(matches.len());
    // A popular library file needs at most one materialization per request.
    let mut uris = BTreeMap::new();
    for matched in matches.into_sorted_vec() {
        check_cancel(cancel)?;
        let entry = matched.entry;
        let Some(uri) = uris
            .entry(entry.file)
            .or_insert_with(|| library::document_uri(matched.source))
        else {
            continue;
        };
        let Some(range) = language::range(matched.source, entry.span) else {
            continue;
        };
        #[allow(deprecated)] // lsp-types retains this legacy wire field.
        result.push(SymbolInformation {
            name: entry.name.to_string(),
            kind: symbol_kind(entry.kind),
            tags: None,
            deprecated: None,
            location: Location::new(uri.clone(), range),
            container_name: matched.binding.container(entry),
        });
    }
    check_cancel(cancel)?;
    to_value(result).map_err(|error| error.to_string())
}

type Rank<'a> = (Tier, (u8, usize), &'a str, &'a str, usize);

struct RankedEntry<'a> {
    rank: Rank<'a>,
    entry: &'a OutlineEntry,
    source: &'a SourceFile,
    binding: Binding<'a>,
}

impl Eq for RankedEntry<'_> {}

impl PartialEq for RankedEntry<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.rank == other.rank
    }
}

impl PartialOrd for RankedEntry<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankedEntry<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank.cmp(&other.rank)
    }
}

fn fuzzy_score(name: &str, query: &str) -> Option<(u8, usize)> {
    let name = name.to_lowercase();
    if query.is_empty() || name == query {
        return Some((0, 0));
    }
    if name.starts_with(query) {
        return Some((1, name.len() - query.len()));
    }
    if let Some(offset) = name.find(query) {
        return Some((2, offset));
    }
    let mut haystack = name.chars();
    for wanted in query.chars() {
        haystack.find(|&found| found == wanted)?;
    }
    Some((3, name.len() - query.len()))
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| "workspace symbols cancelled".into())
}
