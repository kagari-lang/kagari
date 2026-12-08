//! Main-owned diagnostic buckets for exact open-document and context inputs.

use crate::state::{ContextKey, ContextVersion, RunId};
use kagari_source::identity::{FileId, Revision};
use lsp_types::{Diagnostic, NumberOrString};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DiagnosticSource {
    Sema,
    Lint,
}

pub(crate) struct DiagnosticUpdate {
    pub(crate) run: RunId,
    pub(crate) file: FileId,
    pub(crate) source: DiagnosticSource,
    pub(crate) context: ContextKey,
    pub(crate) version: ContextVersion,
    pub(crate) revision: Revision,
    pub(crate) client_version: i32,
    pub(crate) items: Vec<Diagnostic>,
}

type DocumentStamp = (Revision, i32);

#[derive(Default)]
pub(crate) struct DiagnosticStore {
    buckets: BTreeMap<FileId, BTreeMap<(DiagnosticSource, ContextKey), Bucket>>,
}

struct Bucket {
    document: DocumentStamp,
    context: ContextVersion,
    items: Vec<Diagnostic>,
}

impl Bucket {
    fn matches(&self, document: Option<DocumentStamp>, context: Option<ContextVersion>) -> bool {
        document == Some(self.document) && context == Some(self.context)
    }
}

impl DiagnosticStore {
    pub(crate) fn remove_source(&mut self, source: DiagnosticSource) -> BTreeSet<FileId> {
        let mut affected = BTreeSet::new();
        self.buckets.retain(|&file, buckets| {
            let count = buckets.len();
            buckets.retain(|(producer, _), _| *producer != source);
            if count != buckets.len() {
                affected.insert(file);
            }
            !buckets.is_empty()
        });
        affected
    }

    /// `true` means the update was admitted, including an empty contribution.
    pub(crate) fn update(
        &mut self,
        update: DiagnosticUpdate,
        active_run: RunId,
        live_document: Option<DocumentStamp>,
        live_context: Option<ContextVersion>,
    ) -> bool {
        let bucket = Bucket {
            document: (update.revision, update.client_version),
            context: update.version,
            items: update.items,
        };
        if update.run != active_run || !bucket.matches(live_document, live_context) {
            return false;
        }
        self.buckets
            .entry(update.file)
            .or_default()
            .insert((update.source, update.context), bucket);
        true
    }

    /// Evicts invalid inputs and returns every file whose buckets changed.
    pub(crate) fn retain_valid(
        &mut self,
        live_document: impl Fn(FileId) -> Option<DocumentStamp>,
        live_context: impl Fn(&ContextKey) -> Option<ContextVersion>,
    ) -> BTreeSet<FileId> {
        let mut affected = BTreeSet::new();
        self.buckets.retain(|&file, buckets| {
            let document = live_document(file);
            let count = buckets.len();
            buckets.retain(|(_, key), bucket| bucket.matches(document, live_context(key)));
            if count != buckets.len() {
                affected.insert(file);
            }
            !buckets.is_empty()
        });
        affected
    }

    pub(crate) fn merged(
        &self,
        file: FileId,
        live_document: Option<DocumentStamp>,
        live_context: impl Fn(&ContextKey) -> Option<ContextVersion>,
    ) -> Vec<Diagnostic> {
        let Some(buckets) = self.buckets.get(&file) else {
            return Vec::new();
        };
        let mut items: Vec<_> = buckets
            .iter()
            .filter(|((_, key), bucket)| bucket.matches(live_document, live_context(key)))
            .flat_map(|(_, bucket)| &bucket.items)
            .collect();
        items.sort_by_key(|&item| sort_key(item));

        // Equal sort keys can carry distinct metadata. Keep the deterministic bucket
        // order within each group and deduplicate by full LSP diagnostic equality.
        let mut merged = Vec::new();
        let mut group_start = 0;
        for item in items {
            if merged
                .last()
                .is_some_and(|last| sort_key(last) != sort_key(item))
            {
                group_start = merged.len();
            }
            if !merged[group_start..].contains(item) {
                merged.push(item.clone());
            }
        }
        merged
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum CodeKey<'a> {
    Number(i32),
    String(&'a str),
}

type SortKey<'a> = (
    (u32, u32, u32, u32),
    Option<&'a str>,
    Option<CodeKey<'a>>,
    &'a str,
);

fn sort_key(item: &Diagnostic) -> SortKey<'_> {
    let code = item.code.as_ref().map(|code| match code {
        NumberOrString::Number(number) => CodeKey::Number(*number),
        NumberOrString::String(text) => CodeKey::String(text),
    });
    (
        (
            item.range.start.line,
            item.range.start.character,
            item.range.end.line,
            item.range.end.character,
        ),
        item.source.as_deref(),
        code,
        &item.message,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{DiagnosticSeverity, Position, Range};

    const ACTIVE: RunId = RunId(2);
    const VERSION: ContextVersion = ContextVersion(4);
    const DOCUMENT: DocumentStamp = (Revision(3), 6);

    fn update(file: FileId, context: ContextKey, items: Vec<Diagnostic>) -> DiagnosticUpdate {
        DiagnosticUpdate {
            run: ACTIVE,
            file,
            source: DiagnosticSource::Sema,
            context,
            version: VERSION,
            revision: DOCUMENT.0,
            client_version: DOCUMENT.1,
            items,
        }
    }

    #[test]
    fn rejects_stale_first_arrivals_without_creating_buckets() {
        let mut store = DiagnosticStore::default();
        let file = FileId::fresh();
        let incoming = || update(file, ContextKey::Rootless, vec![Diagnostic::default()]);
        let mut old_run = incoming();
        old_run.run = RunId(1);
        assert!(!store.update(old_run, ACTIVE, Some(DOCUMENT), Some(VERSION)));
        for (document, context) in [
            (None, Some(VERSION)),
            (Some((Revision(2), DOCUMENT.1)), Some(VERSION)),
            (Some((DOCUMENT.0, 5)), Some(VERSION)),
            (Some(DOCUMENT), None),
            (Some(DOCUMENT), Some(ContextVersion(3))),
        ] {
            assert!(!store.update(incoming(), ACTIVE, document, context));
        }
        assert!(store.buckets.is_empty());
    }

    #[test]
    fn merges_shared_contexts_independent_of_arrival_and_evicts_stale_buckets() {
        let file = FileId::fresh();
        let rootless = ContextKey::Rootless;
        let loose = ContextKey::RootLoose(1);
        let expected = [Diagnostic {
            message: "error in one context".into(),
            ..Default::default()
        }];
        for error_first in [true, false] {
            let mut store = DiagnosticStore::default();
            let mut updates = [
                update(file, rootless.clone(), expected.to_vec()),
                update(file, loose.clone(), Vec::new()),
            ];
            if !error_first {
                updates.reverse();
            }
            for update in updates {
                assert!(store.update(update, ACTIVE, Some(DOCUMENT), Some(VERSION)));
            }
            assert_eq!(
                store.merged(file, Some(DOCUMENT), |_| Some(VERSION)),
                expected
            );

            // A new run for one context does not erase an older, still-valid bucket.
            let next_run = RunId(3);
            let mut empty = update(file, loose.clone(), Vec::new());
            empty.run = next_run;
            assert!(store.update(empty, next_run, Some(DOCUMENT), Some(VERSION)));
            assert_eq!(
                store.merged(file, Some(DOCUMENT), |_| Some(VERSION)),
                expected
            );

            let live = |key: &ContextKey| (key == &loose).then_some(VERSION);
            assert!(store.merged(file, Some(DOCUMENT), live).is_empty());
            assert_eq!(store.retain_valid(|_| Some(DOCUMENT), live), [file].into());
            assert!(
                store
                    .merged(file, Some(DOCUMENT), |_| Some(VERSION))
                    .is_empty()
            );
            assert_eq!(store.retain_valid(|_| None, live), [file].into());
            assert!(store.buckets.is_empty());
        }
    }

    #[test]
    fn sorts_every_protocol_key_and_deduplicates_only_identical_diagnostics() {
        fn item(
            start: (u32, u32),
            end: (u32, u32),
            source: &str,
            code: NumberOrString,
            message: &str,
        ) -> Diagnostic {
            Diagnostic {
                range: Range::new(Position::new(start.0, start.1), Position::new(end.0, end.1)),
                source: Some(source.into()),
                code: Some(code),
                message: message.into(),
                ..Default::default()
            }
        }

        let code = || NumberOrString::Number(7);
        // Later fields deliberately disagree across adjacent entries so omitting
        // any key changes the order.
        let first = item((0, 5), (9, 0), "z", code(), "z");
        let second = item((1, 2), (9, 0), "z", code(), "z");
        let third = item((1, 3), (2, 9), "z", code(), "z");
        let fourth = item((1, 3), (3, 1), "z", code(), "z");
        let fifth = item((1, 3), (3, 2), "a", code(), "y");
        let warning = Diagnostic {
            severity: Some(DiagnosticSeverity::WARNING),
            ..fifth.clone()
        };
        let sixth = item((1, 3), (3, 2), "a", code(), "z");
        let seventh = item((1, 3), (3, 2), "a", NumberOrString::Number(10), "a");
        let eighth = item((1, 3), (3, 2), "a", NumberOrString::String("0".into()), "a");
        let ninth = item((1, 3), (3, 2), "b", NumberOrString::Number(1), "a");
        let expected = vec![
            first, second, third, fourth, fifth, warning, sixth, seventh, eighth, ninth,
        ];
        let mut scrambled: Vec<_> = expected.iter().rev().cloned().collect();
        scrambled.swap(4, 5);
        scrambled.push(expected[4].clone());
        let file = FileId::fresh();
        let mut store = DiagnosticStore::default();
        assert!(store.update(
            update(file, ContextKey::Rootless, scrambled),
            ACTIVE,
            Some(DOCUMENT),
            Some(VERSION),
        ));
        assert!(store.update(
            update(file, ContextKey::RootLoose(1), vec![expected[4].clone()]),
            ACTIVE,
            Some(DOCUMENT),
            Some(VERSION),
        ));
        assert_eq!(
            store.merged(file, Some(DOCUMENT), |_| Some(VERSION)),
            expected
        );
    }
}
