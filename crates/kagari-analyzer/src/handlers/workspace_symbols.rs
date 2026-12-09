//! Workspace symbol search over the retained lexical index.

use crate::{handlers::symbols::symbol_kind, language, protocol::source_uri};
use kagari_analyzer::{
    lexical_index::{LexicalIndex, OutlineEntry},
    workspace::discovery::CommittedProjectGraph,
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::{identity::FileId, source_database::SourceSnapshot};
use lsp_types::{Location, SymbolInformation};
use serde_json::{Value, to_value};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, BinaryHeap},
    sync::Arc,
};

const MAX_RESULTS: usize = 200;

pub(crate) struct WorkspaceSymbolWork {
    pub(crate) query: String,
    pub(crate) sources: SourceSnapshot,
    pub(crate) index: Arc<LexicalIndex>,
    pub(crate) roots: Vec<Arc<CommittedProjectGraph>>,
    pub(crate) open: BTreeSet<FileId>,
}

impl WorkspaceSymbolWork {
    pub(crate) fn run(self, cancel: &CancellationToken) -> Result<Value, String> {
        let mut active = self.open;
        for root in &self.roots {
            for id in root.bound_files() {
                check_cancel(cancel)?;
                active.insert(id);
            }
        }

        let query = self.query.to_lowercase();
        let mut matches = BinaryHeap::with_capacity(MAX_RESULTS);
        for entry in self.index.prefixed("") {
            check_cancel(cancel)?;
            if !active.contains(&entry.file) {
                continue;
            }
            let Some(source) = self.sources.file(entry.file) else {
                continue;
            };
            let Some(score) = fuzzy_score(&entry.name, &query) else {
                continue;
            };
            let rank = (score, entry.name.as_ref(), source.name(), entry.span.start);
            let candidate = RankedEntry { rank, entry };
            if matches.len() < MAX_RESULTS {
                matches.push(candidate);
            } else if matches.peek().is_some_and(|worst| &candidate < worst) {
                *matches.peek_mut().expect("result heap is full") = candidate;
            }
        }

        let mut result = Vec::with_capacity(matches.len());
        for matched in matches.into_sorted_vec() {
            check_cancel(cancel)?;
            let entry = matched.entry;
            let source = self.sources.file(entry.file).expect("ranked source");
            let Some(uri) = source_uri(source.name()) else {
                continue;
            };
            let Some(range) = language::range(source, entry.span) else {
                continue;
            };
            #[allow(deprecated)] // lsp-types retains this legacy wire field.
            result.push(SymbolInformation {
                name: entry.name.to_string(),
                kind: symbol_kind(entry.kind),
                tags: None,
                deprecated: None,
                location: Location::new(uri, range),
                container_name: entry.container.as_ref().map(ToString::to_string),
            });
        }
        check_cancel(cancel)?;
        to_value(result).map_err(|error| error.to_string())
    }
}

type Rank<'a> = ((u8, usize), &'a str, &'a str, usize);

#[derive(Eq)]
struct RankedEntry<'a> {
    rank: Rank<'a>,
    entry: &'a OutlineEntry,
}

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
