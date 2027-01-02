//! Compare evidence across project owners before merging equivalent edits.

use super::{Selector, Trigger, poll};
use crate::{
    handlers::{RequestInput, refactoring::WorkspaceInputs},
    language::range,
};
use kagari_analyzer::ide::code_actions::{EditPlan, EditTarget};
use kagari_base::cancellation::CancellationToken;
use kagari_source::{
    identity::{FileId, FileSpan, Revision},
    presentation::{Applicability, DiagnosticRecord, TextEdit as SourceEdit},
    source::SourceFile,
};
use lsp_types::{
    CodeAction, DocumentChanges, OneOf, OptionalVersionedTextDocumentIdentifier, TextDocumentEdit,
    TextEdit, WorkspaceEdit,
};
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    mem,
    sync::{Arc, LazyLock},
};

static STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(PartialEq, Eq)]
enum Evidence {
    Indexed(Option<EditTarget>),
    Compiler(Arc<DiagnosticRecord>, Applicability),
}

#[derive(PartialEq, Eq)]
pub(super) struct Candidate {
    selector: Selector,
    title: String,
    edits: Vec<SourceEdit>,
    evidence: Evidence,
}

impl Candidate {
    pub(super) fn indexed(input: &SourceFile, selector: Selector, plan: EditPlan) -> Self {
        let edits = plan
            .edits
            .into_iter()
            .map(|edit| SourceEdit {
                span: FileSpan {
                    file: input.id(),
                    revision: input.revision(),
                    range: edit.span,
                },
                replacement: edit.text,
            })
            .collect();
        Self::new(selector, plan.title, edits, Evidence::Indexed(plan.target))
    }

    pub(super) fn suggestions(
        mut record: DiagnosticRecord,
        trigger: Trigger,
    ) -> impl Iterator<Item = Self> {
        // A different set of alternatives must not invalidate an agreed alternative.
        let suggestions = mem::take(&mut record.suggestions);
        let cause = Arc::new(record);
        suggestions
            .into_iter()
            .filter_map(move |suggestion| match suggestion.applicability {
                Applicability::HasPlaceholders | Applicability::Unspecified => None,
                applicability => {
                    let edits = suggestion.edits().to_vec();
                    Some(Self::new(
                        Selector::Compiler(trigger.clone()),
                        suggestion.message,
                        edits,
                        Evidence::Compiler(cause.clone(), applicability),
                    ))
                }
            })
    }

    fn new(
        selector: Selector,
        title: String,
        mut edits: Vec<SourceEdit>,
        evidence: Evidence,
    ) -> Self {
        edits.sort_unstable_by_key(|edit| site(edit.span));
        Self {
            selector,
            title,
            edits,
            evidence,
        }
    }

    fn workspace_edit(
        &self,
        workspace: &WorkspaceInputs,
        document_changes: bool,
    ) -> Option<WorkspaceEdit> {
        if self.edits.is_empty() {
            return None;
        }
        if self.selector.needs_owner_versions()
            && (!document_changes
                || !matches!(
                    self.evidence,
                    Evidence::Indexed(Some(EditTarget::Local(_) | EditTarget::Rewrite(_)))
                ))
        {
            return None;
        }
        if let Evidence::Compiler(record, _) = &self.evidence {
            if !document_changes {
                return None;
            }
            let primary = record.span?;
            workspace.location(primary)?;
            for label in &record.labels {
                if label.span != primary {
                    workspace.location(label.span)?;
                }
            }
        }
        let mut documents = Vec::new();
        for group in self.edits.chunk_by(|a, b| a.span.file == b.span.file) {
            let id = group[0].span.file;
            if !workspace.editable(id) {
                return None;
            }
            let file = workspace.physical.file(id)?;
            let uri = workspace.uri(file)?;
            let mut edits = Vec::with_capacity(group.len());
            let mut previous = None;
            for edit in group {
                let span = file.local_range(edit.span)?;
                if previous.is_some_and(|(start, end)| start == span.start || end > span.start) {
                    return None;
                }
                edits.push(TextEdit::new(range(file, span)?, edit.replacement.clone()));
                previous = Some((span.start, span.end));
            }
            if !document_changes {
                // Only legacy, single-input IDE plans can reach this branch.
                if group.len() != self.edits.len() {
                    return None;
                }
                return Some(WorkspaceEdit {
                    changes: Some(HashMap::from([(uri, edits)])),
                    ..Default::default()
                });
            }
            documents.push(TextDocumentEdit {
                text_document: OptionalVersionedTextDocumentIdentifier {
                    uri,
                    version: Some(workspace.open.get(&id)?.version),
                },
                edits: edits.into_iter().map(OneOf::Left).collect(),
            });
        }
        Some(WorkspaceEdit {
            document_changes: Some(DocumentChanges::Edits(documents)),
            ..Default::default()
        })
    }
}

pub(super) fn intersect(agreed: &mut Option<Vec<Candidate>>, next: Vec<Candidate>) {
    if let Some(candidates) = agreed {
        candidates.retain(|candidate| next.contains(candidate));
    } else {
        *agreed = Some(next);
    }
}

pub(super) struct Offer {
    pub(super) action: CodeAction,
    pub(super) stamp: String,
    pub(super) selector: Selector,
}

impl Offer {
    pub(super) fn matches(&self, action: &CodeAction, stamp: &str) -> bool {
        self.action.title == action.title && self.action.kind == action.kind && self.stamp == stamp
    }
}

pub(super) fn offers(
    input: &SourceFile,
    request: &RequestInput<'_>,
    workspace: &WorkspaceInputs,
    agreed: Vec<Candidate>,
    cancel: &CancellationToken,
) -> Result<Vec<Offer>, String> {
    if agreed.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut views: Vec<_> = request
        .views
        .iter()
        .map(|view| STAMPS.hash_one((view.revision(), view.physical_sources().packages())))
        .collect();
    views.sort_unstable();
    let context = STAMPS.hash_one((
        input.name(),
        input.id(),
        input.revision(),
        workspace.open.get(&input.id()),
        request.generation,
        request.client.document_changes,
        views,
    ));
    for candidate in &agreed {
        poll(cancel)?;
        let Some(edit) = candidate.workspace_edit(workspace, request.client.document_changes)
        else {
            continue;
        };
        let changes: Vec<_> = candidate
            .edits
            .iter()
            .map(|edit| {
                (
                    site(edit.span),
                    workspace
                        .open
                        .get(&edit.span.file)
                        .map(|doc| (doc.epoch, doc.version)),
                    &edit.replacement,
                )
            })
            .collect();
        let stamp = STAMPS.hash_one((
            context,
            &candidate.selector,
            &candidate.title,
            &changes,
            evidence_stamp(workspace, request, &candidate.evidence),
        ));
        if !seen.insert(changes) {
            continue;
        }
        workspace
            .touched
            .borrow_mut()
            .extend(candidate.edits.iter().map(|edit| edit.span.file));
        let is_preferred = match &candidate.evidence {
            Evidence::Compiler(_, Applicability::MaybeIncorrect)
            | Evidence::Indexed(Some(
                EditTarget::Fields { todo: Some(_), .. }
                | EditTarget::MatchArms { .. }
                | EditTarget::Rewrite(_)
                | EditTarget::Local(_),
            )) => Some(false),
            _ => None,
        };
        result.push(Offer {
            action: CodeAction {
                title: candidate.title.clone(),
                kind: Some(candidate.selector.kind()),
                is_preferred,
                edit: Some(edit),
                ..CodeAction::default()
            },
            stamp: format!("{stamp:016x}"),
            selector: candidate.selector.clone(),
        });
    }
    Ok(result)
}

fn site(span: FileSpan) -> (FileId, Revision, usize, usize) {
    (span.file, span.revision, span.range.start, span.range.end)
}

fn evidence_stamp(
    workspace: &WorkspaceInputs,
    request: &RequestInput<'_>,
    evidence: &Evidence,
) -> u64 {
    let document = |span: FileSpan| (site(span), workspace.open.get(&span.file));
    match evidence {
        Evidence::Indexed(None) => STAMPS.hash_one(()),
        Evidence::Indexed(Some(EditTarget::Rewrite(proof))) => {
            STAMPS.hash_one((proof, request.owner_versions))
        }
        Evidence::Indexed(Some(EditTarget::Local(local))) => {
            STAMPS.hash_one((local, request.owner_versions))
        }
        Evidence::Indexed(Some(EditTarget::Declaration(id, origin))) => {
            STAMPS.hash_one((id, document(*origin)))
        }
        Evidence::Indexed(Some(EditTarget::Fields {
            constructor,
            applied,
            todo,
        })) => STAMPS.hash_one((
            &constructor.0,
            document(constructor.1),
            applied,
            todo.as_ref().map(|(id, origin)| (id, document(*origin))),
        )),
        Evidence::Indexed(Some(EditTarget::MatchArms {
            applied,
            enumeration,
            path,
            todo,
        })) => STAMPS.hash_one((
            applied,
            document(*enumeration),
            &path.0,
            document(path.1),
            &todo.0,
            document(todo.1),
        )),
        Evidence::Indexed(Some(EditTarget::Import {
            origin,
            bindings,
            member,
        })) => STAMPS.hash_one((document(*origin), bindings.as_ref(), member.map(document))),
        Evidence::Compiler(record, applicability) => {
            let labels: Vec<_> = record
                .labels
                .iter()
                .map(|label| (document(label.span), label.style as u8, &label.message))
                .collect();
            STAMPS.hash_one((
                *applicability as u8,
                record.severity as u8,
                &record.code,
                record.slug,
                record.span.map(document),
                &record.message,
                &record.notes,
                &record.helps,
                labels,
            ))
        }
    }
}
