//! Bounded spelling alternatives. Do not publish a winner from a partial search.
use kagari_base::cancellation::CancellationToken;
use strsim::osa_distance;

const MAX_NAMES: usize = 256;
const MAX_BYTES: usize = 64;

pub(crate) struct Search<'a> {
    query: &'a str,
    cancel: &'a CancellationToken,
    remaining: usize,
    distance: usize,
    best: Option<String>,
}

impl<'a> Search<'a> {
    pub(crate) fn new(query: &'a str, cancel: &'a CancellationToken) -> Option<Self> {
        cancel.check().ok()?;
        if query.len() > MAX_BYTES || query.chars().count() < 3 {
            return None;
        }
        Some(Self {
            query,
            cancel,
            remaining: MAX_NAMES,
            distance: if query.chars().count() >= 8 { 3 } else { 2 },
            best: None,
        })
    }

    /// Count every spelling, including candidates rejected by the visibility filter.
    /// An equal minimum (including duplicate declarations) has no unique winner.
    pub(crate) fn consider(&mut self, name: &str, visible: impl FnOnce() -> bool) -> Option<()> {
        self.cancel.check().ok()?;
        self.remaining = self.remaining.checked_sub(1)?;
        if name.len() > MAX_BYTES || name == self.query {
            return None;
        }
        if name.is_empty()
            || self.query.chars().count().abs_diff(name.chars().count()) > self.distance
        {
            return Some(());
        }
        let distance = osa_distance(self.query, name);
        if distance <= self.distance && visible() {
            self.best = (distance < self.distance).then(|| name.to_owned());
            self.distance = distance;
        }
        Some(())
    }

    pub(crate) fn finish(self) -> Option<String> {
        self.cancel.check().ok()?;
        self.best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SemanticDb;
    use kagari_source::{
        diagnostic::DiagnosticKind,
        presentation::{Applicability, DiagnosticSource},
        source::SourceFile,
        source_database::SourceSnapshot,
    };
    use std::{slice, sync::Arc};

    #[test]
    fn visible_and_unambiguous_spellings() {
        let text = include_str!("../tests/fixtures/analysis/spellings.kgr");
        let source = Arc::new(SourceFile::new("spellings.kgr", text));
        let cancel = CancellationToken::default();
        let snapshot = SemanticDb::default()
            .snapshot(SourceSnapshot::single_file(source.clone()), &cancel)
            .unwrap();
        let analysis = snapshot
            .module(source.id())
            .unwrap()
            .analyze(&cancel)
            .unwrap();
        for (typo, expected) in [
            ("Plyaer", Some("Player")),
            ("amonut", Some("amount")),
            ("healht", Some("health")),
            ("scose", None),
            ("balnace", Some("balance")),
            ("laod", Some("load")),
            ("futrue", None),
        ] {
            let diagnostic = analysis
                .diagnostics()
                .iter()
                .find(|d| match &d.kind {
                    DiagnosticKind::UnknownName { name }
                    | DiagnosticKind::UnknownType {
                        type_name: name, ..
                    } => name == typo,
                    _ => false,
                })
                .unwrap_or_else(|| panic!("missing {typo} in {:?}", analysis.diagnostics()));
            let record =
                snapshot.diagnostic_record(source.id(), diagnostic, |_| DiagnosticSource::Editable);
            let Some(expected) = expected else {
                assert!(record.suggestions.is_empty(), "{record:?}");
                continue;
            };
            let [suggestion] = record.suggestions.as_slice() else {
                panic!("{record:?}")
            };
            assert_eq!(suggestion.applicability, Applicability::MaybeIncorrect);
            let [edit] = suggestion.edits() else {
                panic!("{suggestion:?}")
            };
            assert_eq!(Some(edit.span), record.span);
            assert_eq!(&text[edit.span.range.start..edit.span.range.end], typo);
            assert_eq!(edit.replacement, expected);
            let readonly =
                snapshot.diagnostic_record(source.id(), diagnostic, |_| DiagnosticSource::ReadOnly);
            assert!(readonly.suggestions.is_empty());
            assert_eq!(readonly.helps, slice::from_ref(&suggestion.message));
        }
    }

    #[test]
    fn partial_search_has_no_winner() {
        let cancel = CancellationToken::default();
        let lookup = |count, stop| {
            let mut search = Search::new("countr", &cancel)?;
            search.consider("counter", || true)?;
            for _ in 1..count {
                search.consider("hidden", || false)?;
            }
            if stop {
                cancel.cancel();
            }
            search.finish()
        };
        assert_eq!(lookup(MAX_NAMES, false).as_deref(), Some("counter"));
        assert_eq!(lookup(MAX_NAMES + 1, false), None);
        assert_eq!(lookup(1, true), None);
    }
}
