//! Speculative checking for one physical document. Never publish a draft
//! or use its revision or lowering-local IDs in a resolve token.

use crate::{AnalyzerQueries, file::SelectedBody, ide::imports::SourceEdit};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::identity::FileId;

// One interactive request may reparse one bounded document. snapshot_edit can
// fall back to rebuilding the declaration graph, so bound those inputs too.
pub(super) const DOCUMENT_BYTES: usize = 512 * 1024;
const PROJECT_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct Drafts<'a> {
    view: &'a ProjectView,
    file: FileId,
    original: &'a str,
    insertion_budget: usize,
    database: SemanticDb,
    cancel: &'a CancellationToken,
}

pub(super) fn prepare<'a>(
    view: &'a ProjectView,
    file: FileId,
    cancel: &'a CancellationToken,
) -> Option<Drafts<'a>> {
    let inputs = view.physical_sources();
    let original = inputs.file(file)?.text();
    let insertion_budget = DOCUMENT_BYTES.checked_sub(original.len())?;
    let mut budget = PROJECT_BYTES;
    for input in inputs.files() {
        cancel.check().ok()?;
        budget = budget.checked_sub(input.text().len().checked_add(1)?)?;
    }
    Some(Drafts {
        view,
        file,
        original,
        insertion_budget,
        database: view.inputs().database().ok()?,
        cancel,
    })
}

impl Drafts<'_> {
    // Each candidate gets its own revision and document budget. Never apply
    // the final edit to the isolated initializer probe.
    pub(super) fn edited(&mut self, edits: &[SourceEdit]) -> Option<ProjectView> {
        let mut remaining = self.insertion_budget;
        let mut text = String::new();
        let mut start = 0;
        for edit in edits {
            self.cancel.check().ok()?;
            remaining = remaining.checked_sub(edit.text.len())?;
            self.original.get(edit.span.start..edit.span.end)?;
            text.push_str(self.original.get(start..edit.span.start)?);
            text.push_str(&edit.text);
            start = edit.span.end;
        }
        text.push_str(self.original.get(start..)?);
        let sources = self.view.physical_sources().replace_text(self.file, text)?;
        self.database
            .snapshot_edit(self.view, sources, self.file, self.cancel)
            .ok()
    }
}

/// `at` is in the edited document. The caller must also check the identity of
/// the enclosing declaration and the semantic facts affected by its rewrite.
pub(super) fn body<'a>(
    draft: &'a ProjectView,
    file: FileId,
    at: usize,
    cancel: &CancellationToken,
) -> Option<SelectedBody<'a>> {
    let module = draft.queries().analysis_at(file, at)?;
    if !module.syntax().physical_parse().diagnostics().is_empty()
        || !module.declarations_eligible(cancel).ok()?
    {
        return None;
    }
    let body = SelectedBody::at(module, at, cancel).ok()??;
    let queries = body.queries(cancel);
    queries
        .facts()
        .typed
        .body(queries.body_owner()?)?
        .is_valid()
        .then_some(body)
}
