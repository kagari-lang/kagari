//! Main-owned diagnostic buckets for exact document and context inputs.

use crate::{
    check_runner::external::VerifiedSource,
    state::{ContextKey, ContextVersion, RunId},
};
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};
use lsp_types::{Diagnostic, NumberOrString};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DiagnosticSource {
    Sema,
    Lint,
    WorkspaceCheck,
    ExternalCheck,
}

impl DiagnosticSource {
    pub(crate) fn workspace(self) -> bool {
        matches!(self, Self::WorkspaceCheck | Self::ExternalCheck)
    }
}

pub(crate) struct DiagnosticUpdate {
    pub(crate) run: RunId,
    pub(crate) file: FileId,
    pub(crate) source: DiagnosticSource,
    pub(crate) context: ContextKey,
    pub(crate) version: ContextVersion,
    pub(crate) stamp: DiagnosticInputStamp,
    pub(crate) items: Vec<Diagnostic>,
}

#[cfg(test)]
impl DiagnosticUpdate {
    pub(crate) fn client_version(&self) -> Option<i32> {
        self.stamp.client_version()
    }
}

pub(crate) enum DiagnosticInputStamp {
    Open {
        revision: Revision,
        client_version: i32,
    },
    Workspace {
        revision: Revision,
        client_version: Option<i32>,
    },
    VerifiedExternal {
        source: VerifiedSource,
        client_version: Option<i32>,
    },
}

impl DiagnosticInputStamp {
    fn belongs_to(&self, producer: DiagnosticSource) -> bool {
        matches!(
            (self, producer),
            (
                Self::Open { .. },
                DiagnosticSource::Sema | DiagnosticSource::Lint
            ) | (Self::Workspace { .. }, DiagnosticSource::WorkspaceCheck)
                | (
                    Self::VerifiedExternal { .. },
                    DiagnosticSource::ExternalCheck
                )
        )
    }

    fn client_version(&self) -> Option<i32> {
        match self {
            Self::Open { client_version, .. } => Some(*client_version),
            Self::Workspace { client_version, .. }
            | Self::VerifiedExternal { client_version, .. } => *client_version,
        }
    }

    fn matches(&self, live: LiveDocument<'_>) -> bool {
        if self.client_version() != live.client_version {
            return false;
        }
        match self {
            Self::Open { revision, .. } | Self::Workspace { revision, .. } => {
                *revision == live.source.revision()
            }
            Self::VerifiedExternal { source, .. } => source.matches(live.source),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LiveDocument<'a> {
    pub(crate) source: &'a Arc<SourceFile>,
    pub(crate) client_version: Option<i32>,
}

#[derive(Default)]
pub(crate) struct DiagnosticStore {
    buckets: BTreeMap<FileId, BTreeMap<(DiagnosticSource, ContextKey), Bucket>>,
}

struct Bucket {
    run: RunId,
    stamp: DiagnosticInputStamp,
    context: ContextVersion,
    items: Vec<Diagnostic>,
}

impl Bucket {
    fn matches(
        &self,
        producer: DiagnosticSource,
        document: Option<LiveDocument<'_>>,
        context: Option<ContextVersion>,
        active_workspace: Option<RunId>,
    ) -> bool {
        (!producer.workspace() || active_workspace == Some(self.run))
            && context == Some(self.context)
            && document.is_some_and(|document| self.stamp.matches(document))
    }
}

impl DiagnosticStore {
    pub(crate) fn contributors(&self, file: FileId) -> impl Iterator<Item = &ContextKey> {
        self.buckets
            .get(&file)
            .into_iter()
            .flat_map(|buckets| buckets.keys().map(|(_, key)| key))
    }

    /// After Main prunes invalid inputs, even an empty open contribution
    /// proves completion. A workspace bucket cannot substitute for it.
    pub(crate) fn has_open_diagnostics(
        &self,
        file: FileId,
        context: &ContextKey,
        lint: bool,
    ) -> bool {
        self.buckets.get(&file).is_some_and(|buckets| {
            buckets.contains_key(&(DiagnosticSource::Sema, context.clone()))
                && (!lint || buckets.contains_key(&(DiagnosticSource::Lint, context.clone())))
        })
    }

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
        active_run: Option<RunId>,
        live_document: Option<LiveDocument<'_>>,
        live_context: Option<ContextVersion>,
    ) -> bool {
        let bucket = Bucket {
            run: update.run,
            stamp: update.stamp,
            context: update.version,
            items: update.items,
        };
        if !bucket.stamp.belongs_to(update.source)
            || Some(update.run) != active_run
            || !bucket.matches(update.source, live_document, live_context, active_run)
        {
            return false;
        }
        self.buckets
            .entry(update.file)
            .or_default()
            .insert((update.source, update.context), bucket);
        true
    }

    /// Evicts invalid inputs and returns every file whose buckets changed.
    pub(crate) fn retain_valid<'a>(
        &mut self,
        live_document: impl Fn(FileId) -> Option<LiveDocument<'a>>,
        live_context: impl Fn(&ContextKey) -> Option<ContextVersion>,
        active_workspace: Option<RunId>,
    ) -> BTreeSet<FileId> {
        let mut affected = BTreeSet::new();
        self.buckets.retain(|&file, buckets| {
            let document = live_document(file);
            let count = buckets.len();
            buckets.retain(|(source, key), bucket| {
                bucket.matches(*source, document, live_context(key), active_workspace)
            });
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
        live_document: Option<LiveDocument<'_>>,
        live_context: impl Fn(&ContextKey) -> Option<ContextVersion>,
        active_workspace: Option<RunId>,
    ) -> Vec<Diagnostic> {
        let Some(buckets) = self.buckets.get(&file) else {
            return Vec::new();
        };
        let mut items: Vec<_> = buckets
            .iter()
            .filter(|((source, key), bucket)| {
                bucket.matches(*source, live_document, live_context(key), active_workspace)
            })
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
    const CLIENT_VERSION: i32 = 6;

    fn document(source: &Arc<SourceFile>) -> LiveDocument<'_> {
        LiveDocument {
            source,
            client_version: Some(CLIENT_VERSION),
        }
    }

    fn update(file: FileId, context: ContextKey, items: Vec<Diagnostic>) -> DiagnosticUpdate {
        DiagnosticUpdate {
            run: ACTIVE,
            file,
            source: DiagnosticSource::Sema,
            context,
            version: VERSION,
            stamp: DiagnosticInputStamp::Open {
                revision: Revision::default(),
                client_version: CLIENT_VERSION,
            },
            items,
        }
    }

    #[test]
    fn rejects_stale_first_arrivals_without_creating_buckets() {
        let mut store = DiagnosticStore::default();
        let source_file = Arc::new(SourceFile::new("test.kgr", ""));
        let file = source_file.id();
        let source = document(&source_file);
        let incoming = || update(file, ContextKey::Rootless, vec![Diagnostic::default()]);
        let mut old_run = incoming();
        old_run.run = RunId(1);
        assert!(!store.update(old_run, Some(ACTIVE), Some(source), Some(VERSION)));
        for (document, context) in [
            (None, Some(VERSION)),
            (
                Some(LiveDocument {
                    client_version: Some(5),
                    ..source
                }),
                Some(VERSION),
            ),
            (Some(source), None),
            (Some(source), Some(ContextVersion(3))),
        ] {
            assert!(!store.update(incoming(), Some(ACTIVE), document, context));
        }
        let mut wrong_revision = incoming();
        wrong_revision.stamp = DiagnosticInputStamp::Open {
            revision: Revision(2),
            client_version: CLIENT_VERSION,
        };
        assert!(!store.update(wrong_revision, Some(ACTIVE), Some(source), Some(VERSION)));
        assert!(store.buckets.is_empty());
    }

    #[test]
    fn merges_shared_contexts_independent_of_arrival_and_evicts_stale_buckets() {
        let source_file = Arc::new(SourceFile::new("test.kgr", ""));
        let file = source_file.id();
        let source = document(&source_file);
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
                assert!(store.update(update, Some(ACTIVE), Some(source), Some(VERSION)));
            }
            assert_eq!(
                store.merged(file, Some(source), |_| Some(VERSION), None),
                expected
            );

            // A new run for one context does not erase an older, still-valid bucket.
            let next_run = RunId(3);
            let mut empty = update(file, loose.clone(), Vec::new());
            empty.run = next_run;
            assert!(store.update(empty, Some(next_run), Some(source), Some(VERSION)));
            assert_eq!(
                store.merged(file, Some(source), |_| Some(VERSION), None),
                expected
            );

            let live = |key: &ContextKey| (key == &loose).then_some(VERSION);
            assert!(store.merged(file, Some(source), live, None).is_empty());
            assert_eq!(
                store.retain_valid(|_| Some(source), live, None),
                [file].into()
            );
            assert!(
                store
                    .merged(file, Some(source), |_| Some(VERSION), None)
                    .is_empty()
            );
            assert_eq!(store.retain_valid(|_| None, live, None), [file].into());
            assert!(store.buckets.is_empty());
        }
    }

    #[test]
    fn obsolete_workspace_runs_cannot_clear_or_merge_current_buckets() {
        let source = Arc::new(SourceFile::new("test.kgr", ""));
        let file = source.id();
        let live = Some(LiveDocument {
            source: &source,
            client_version: None,
        });
        let mut store = DiagnosticStore::default();
        let context = ContextKey::RootLoose(1);
        let workspace = |run, items| DiagnosticUpdate {
            run,
            file,
            source: DiagnosticSource::WorkspaceCheck,
            context: context.clone(),
            version: VERSION,
            stamp: DiagnosticInputStamp::Workspace {
                revision: source.revision(),
                client_version: None,
            },
            items,
        };
        let expected = vec![Diagnostic {
            message: "checked".into(),
            ..Default::default()
        }];
        assert!(store.update(
            workspace(ACTIVE, expected.clone()),
            Some(ACTIVE),
            live,
            Some(VERSION)
        ));
        let stale = workspace(RunId(1), Vec::new());
        assert!(!store.update(stale, Some(ACTIVE), live, Some(VERSION)));
        assert_eq!(
            store.merged(file, live, |_| Some(VERSION), Some(ACTIVE)),
            expected
        );
        let next = Some(RunId(3));
        assert!(store.merged(file, live, |_| Some(VERSION), next).is_empty());
        assert_eq!(
            store.retain_valid(|_| live, |_| Some(VERSION), next),
            [file].into()
        );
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
        let source_file = Arc::new(SourceFile::new("test.kgr", ""));
        let file = source_file.id();
        let source = document(&source_file);
        let mut store = DiagnosticStore::default();
        assert!(store.update(
            update(file, ContextKey::Rootless, scrambled),
            Some(ACTIVE),
            Some(source),
            Some(VERSION),
        ));
        assert!(store.update(
            update(file, ContextKey::RootLoose(1), vec![expected[4].clone()]),
            Some(ACTIVE),
            Some(source),
            Some(VERSION),
        ));
        assert_eq!(
            store.merged(file, Some(source), |_| Some(VERSION), None),
            expected
        );
    }
}
