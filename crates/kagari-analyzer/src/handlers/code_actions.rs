//! LSP code actions, diagnostic admission and revision-bound edit resolution.

use crate::{
    handlers::RequestInput,
    language::{offset, range},
    protocol::{source_name, source_uri},
};
use kagari_analyzer::ide::{
    code_actions::{self, EditPlan},
    imports,
};
use kagari_base::{cancellation::CancellationToken, identifier::is_identifier, span::Span};
use kagari_lint::{lint_files, policy::Policy};
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionParams, Diagnostic, NumberOrString, Range, TextEdit, Uri,
    WorkspaceEdit,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    sync::LazyLock,
};

static STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResolveData {
    uri: Uri,
    file: FileId,
    revision: Revision,
    query: ActionQuery,
    stamp: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct ActionQuery {
    range: Range,
    diagnostics: Vec<Diagnostic>,
    quickfix: bool,
    organize: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Candidate {
    kind: CodeActionKind,
    plan: EditPlan,
}

pub(crate) fn run(
    input: &SourceFile,
    request: &RequestInput<'_>,
    params: CodeActionParams,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let only = params.context.only.as_deref().unwrap_or_default();
    let query = ActionQuery {
        range: params.range,
        diagnostics: params.context.diagnostics,
        quickfix: only.is_empty() || only.contains(&CodeActionKind::QUICKFIX),
        organize: only
            .iter()
            .any(|kind| matches!(kind.as_str(), "source" | "source.organizeImports")),
    };
    let uri = source_uri(input.name()).ok_or("code action input has no URI")?;
    let mut actions = Vec::new();
    for candidate in collect(input, request, &query, cancel)? {
        poll(cancel)?;
        let mut action = CodeAction {
            title: candidate.plan.title.clone(),
            kind: Some(candidate.kind.clone()),
            ..CodeAction::default()
        };
        if request.client.code_action_edit {
            action.data = Some(
                to_value(ResolveData {
                    uri: uri.clone(),
                    file: input.id(),
                    revision: input.revision(),
                    stamp: stamp(input, request, &candidate),
                    query: query.clone(),
                })
                .map_err(|error| error.to_string())?,
            );
        } else {
            action.edit = Some(workspace_edit(input, &uri, &candidate.plan)?);
        }
        actions.push(action);
    }
    poll(cancel)?;
    to_value(actions).map_err(|error| error.to_string())
}

pub(crate) fn resolve_uri(action: &CodeAction) -> Result<Uri, String> {
    Ok(decode(action)?.uri)
}

pub(crate) fn resolve(
    input: &SourceFile,
    request: &RequestInput<'_>,
    mut action: CodeAction,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let data = decode(&action)?;
    if data.file != input.id()
        || data.revision != input.revision()
        || source_name(&data.uri)? != input.name()
    {
        return Err("code action input no longer matches the current document".into());
    }
    let candidate = collect(input, request, &data.query, cancel)?
        .into_iter()
        .find(|candidate| {
            action.title == candidate.plan.title
                && action.kind.as_ref() == Some(&candidate.kind)
                && data.stamp == stamp(input, request, candidate)
        })
        .ok_or("code action identity is invalid or stale")?;
    action.edit = Some(workspace_edit(input, &data.uri, &candidate.plan)?);
    action.command = None;
    poll(cancel)?;
    to_value(action).map_err(|error| error.to_string())
}

fn decode(action: &CodeAction) -> Result<ResolveData, String> {
    let value = action
        .data
        .as_ref()
        .ok_or("missing code action resolve data")?;
    let data = ResolveData::deserialize(value)
        .map_err(|error| format!("invalid code action data: {error}"))?;
    source_name(&data.uri)?;
    Ok(data)
}

fn collect(
    input: &SourceFile,
    request: &RequestInput<'_>,
    query: &ActionQuery,
    cancel: &CancellationToken,
) -> Result<Vec<Candidate>, String> {
    let at = offset(input, query.range.start).ok_or("invalid code action selection start")?;
    let end = offset(input, query.range.end)
        .filter(|end| at <= *end)
        .ok_or("invalid code action selection end")?;
    let mut agreed: Option<Vec<Candidate>> = None;
    for view in request.views {
        poll(cancel)?;
        let mut next = Vec::new();
        if query.organize {
            let mut edits = Vec::new();
            for module in view.modules() {
                poll(cancel)?;
                if module.source().origin_id() == input.id() {
                    edits.extend(imports::organize(module, input));
                }
            }
            edits.sort_by_key(|edit| edit.span.start);
            if !edits.is_empty() {
                next.push(Candidate {
                    kind: CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
                    plan: EditPlan {
                        title: "Organize imports".into(),
                        edits,
                        target: None,
                    },
                });
            }
        }
        if query.quickfix && !query.diagnostics.is_empty() {
            for plan in fixes(
                input,
                view,
                request,
                &query.diagnostics,
                Span::new(at, end),
                cancel,
            )? {
                let candidate = Candidate {
                    kind: CodeActionKind::QUICKFIX,
                    plan,
                };
                if !next.contains(&candidate) {
                    next.push(candidate);
                }
            }
        }
        if let Some(agreed) = &mut agreed {
            agreed.retain(|candidate| next.contains(candidate));
        } else {
            agreed = Some(next);
        }
    }
    Ok(agreed.unwrap_or_default())
}

fn fixes(
    input: &SourceFile,
    view: &ProjectView,
    request: &RequestInput<'_>,
    diagnostics: &[Diagnostic],
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Vec<EditPlan>, String> {
    let requested = |source: &str, code: &str, span: Span| {
        span.start <= selection.end && selection.start <= span.end
            && range(input, span).is_some_and(|span| diagnostics.iter().any(|diagnostic| {
                diagnostic.range == span && diagnostic.source.as_deref() == Some(source)
                    && matches!(&diagnostic.code, Some(NumberOrString::String(value)) if value == code)
            }))
    };
    let mut plans = Vec::new();
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.source.as_deref() == Some("kagari"))
    {
        for diagnostic in view
            .diagnostics(input.id(), cancel)
            .map_err(|error| error.to_string())?
        {
            poll(cancel)?;
            if let Some(span) = diagnostic.span
                && requested("kagari", diagnostic.kind.code(), span)
            {
                let spelling = &input.text()[span.start..span.end];
                let files = request
                    .lexical
                    .filter(|_| is_identifier(spelling))
                    .map(|index| imports::candidate_files(index, spelling));
                plans.extend(
                    code_actions::semantic_fixes(view, input, &diagnostic, files.as_ref(), cancel)
                        .map_err(|error| error.to_string())?,
                );
            }
        }
    }
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.source.as_deref() == Some("kagari-lint"))
    {
        let lints = lint_files(view, [input.id()], cancel)
            .and_then(|evidence| evidence.replay(&Policy::default(), cancel))
            .map_err(|error| error.to_string())?;
        for record in lints {
            poll(cancel)?;
            let Some(span) = record.span else { continue };
            if requested("kagari-lint", &record.code, span.range)
                && span.file == input.id()
                && span.revision == input.revision()
                && let Some(plan) =
                    code_actions::unused_suppression(view, input, span.range, &record.code, cancel)
                        .map_err(|error| error.to_string())?
            {
                plans.push(plan);
            }
        }
    }
    Ok(plans)
}

fn stamp(input: &SourceFile, request: &RequestInput<'_>, candidate: &Candidate) -> String {
    let mut views: Vec<_> = request
        .views
        .iter()
        .map(|view| STAMPS.hash_one((view.revision(), view.physical_sources().packages())))
        .collect();
    views.sort_unstable();
    let edits: Vec<_> = candidate
        .plan
        .edits
        .iter()
        .map(|edit| (edit.span.start, edit.span.end, &edit.text))
        .collect();
    let stamp = STAMPS.hash_one((
        input.name(),
        input.id(),
        input.revision(),
        views,
        candidate.kind.as_str(),
        &candidate.plan.title,
        edits,
        candidate.plan.target.as_ref().map(|(target, origin)| {
            (
                target,
                origin.file,
                origin.revision,
                origin.range.start,
                origin.range.end,
            )
        }),
    ));
    format!("{stamp:016x}")
}

fn workspace_edit(input: &SourceFile, uri: &Uri, plan: &EditPlan) -> Result<WorkspaceEdit, String> {
    let edits = plan
        .edits
        .iter()
        .map(|edit| {
            let range = range(input, edit.span).ok_or("code action has an invalid edit span")?;
            Ok(TextEdit::new(range, edit.text.clone()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(WorkspaceEdit {
        changes: Some(HashMap::from([(uri.clone(), edits)])),
        ..Default::default()
    })
}

fn poll(cancel: &CancellationToken) -> Result<(), String> {
    cancel.check().map_err(|_| "code action cancelled".into())
}
