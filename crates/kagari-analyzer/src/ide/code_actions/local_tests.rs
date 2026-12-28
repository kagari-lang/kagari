//! Physical sources and edit application shared by the inverse local actions.

use super::EditPlan;
use crate::query_tests::{fixture_module, set_fixture, with_foundation};
use kagari_base::span::Span;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{identity::FileId, source_database::SourceDatabase};

pub(super) fn project(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    (view, file)
}

pub(super) fn checked(text: &str) -> (ProjectView, FileId) {
    let (view, file) = project(text);
    let diagnostics = view.diagnostics(file, &Default::default()).unwrap();
    assert!(diagnostics.is_empty(), "{text}\n{diagnostics:?}");
    (view, file)
}

pub(super) fn select(text: &str, part: &str) -> Span {
    let start = text.find(part).unwrap();
    Span::new(start, start + part.len())
}

pub(super) fn apply_edits(text: &str, plan: &EditPlan) -> String {
    let mut result = text.to_owned();
    let mut next = usize::MAX;
    for edit in plan.edits.iter().rev() {
        assert!(edit.span.end <= next && edit.span.start < next);
        next = edit.span.start;
        result.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    result
}
