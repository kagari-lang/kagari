//! LSP code actions, diagnostic admission and revision-bound edit resolution.

mod edits;
#[cfg(test)]
mod tests;

use self::edits::{Candidate, Offer};
use crate::{
    handlers::{RequestInput, refactoring::WorkspaceInputs},
    language::{offset, range},
    protocol::{source_name, source_uri},
};
use kagari_analyzer::ide::{
    code_actions::{self, EditPlan},
    imports,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_lint::{lint_files, policy::Policy};
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::{FileId, Revision},
    presentation::DiagnosticSource,
    source::SourceFile,
};
use lsp_types::{CodeAction, CodeActionKind, CodeActionParams, NumberOrString, Range, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};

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
    compiler: Vec<Trigger>,
    lints: Vec<Trigger>,
    organize: bool,
    annotation: bool,
}

// Resolve needs only these selectors. Recompute evidence from the current view
// instead of copying messages and related locations into every action.
#[derive(Clone, Deserialize, Serialize)]
struct Trigger {
    range: Range,
    code: String,
}

pub(crate) fn run(
    input: &SourceFile,
    request: &RequestInput<'_>,
    params: CodeActionParams,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let only = params.context.only.as_deref().unwrap_or_default();
    let mut query = ActionQuery {
        range: params.range,
        compiler: Vec::new(),
        lints: Vec::new(),
        annotation: only.is_empty()
            || only
                .iter()
                .any(|kind| matches!(kind.as_str(), "refactor" | "refactor.rewrite")),
        organize: only
            .iter()
            .any(|kind| matches!(kind.as_str(), "source" | "source.organizeImports")),
    };
    if only.is_empty() || only.contains(&CodeActionKind::QUICKFIX) {
        for diagnostic in params.context.diagnostics {
            poll(cancel)?;
            let Some(NumberOrString::String(code)) = diagnostic.code else {
                continue;
            };
            let trigger = Trigger {
                code,
                range: diagnostic.range,
            };
            match diagnostic.source.as_deref() {
                Some("kagari") => query.compiler.push(trigger),
                Some("kagari-lint") => query.lints.push(trigger),
                _ => {}
            }
        }
    }
    let uri = source_uri(input.name()).ok_or("code action input has no URI")?;
    let mut actions = Vec::new();
    for Offer { mut action, stamp } in collect(input, request, &query, cancel)? {
        poll(cancel)?;
        if request.client.code_action_edit {
            action.edit = None;
            action.data = Some(
                to_value(ResolveData {
                    uri: uri.clone(),
                    file: input.id(),
                    revision: input.revision(),
                    stamp,
                    query: query.clone(),
                })
                .map_err(|error| error.to_string())?,
            );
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
    action: CodeAction,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let data = decode(&action)?;
    if data.file != input.id()
        || data.revision != input.revision()
        || source_name(&data.uri)? != input.name()
    {
        return Err("code action input no longer matches the current document".into());
    }
    let mut resolved = collect(input, request, &data.query, cancel)?
        .into_iter()
        .find(|offer| offer.matches(&action, &data.stamp))
        .ok_or("code action identity is invalid or stale")?
        .action;
    resolved.data = action.data;
    poll(cancel)?;
    to_value(resolved).map_err(|error| error.to_string())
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
) -> Result<Vec<Offer>, String> {
    let workspace = request
        .workspace
        .ok_or("code action has no admitted workspace")?;
    let at = offset(input, query.range.start).ok_or("invalid code action selection start")?;
    let end = offset(input, query.range.end)
        .filter(|end| at <= *end)
        .ok_or("invalid code action selection end")?;
    let mut agreed = None;
    for view in request.views {
        poll(cancel)?;
        let mut next = Vec::new();
        if query.annotation
            && let Some(plan) = code_actions::annotation(view, input, Span::new(at, end), cancel)
                .map_err(|error| error.to_string())?
        {
            next.push(Candidate::indexed(
                input,
                CodeActionKind::REFACTOR_REWRITE,
                plan,
            ));
        }
        if query.organize {
            let mut edits = Vec::new();
            for module in view.modules() {
                poll(cancel)?;
                if module.source().origin_id() == input.id() {
                    edits.extend(imports::organize(module, input));
                }
            }
            if !edits.is_empty() {
                next.push(Candidate::indexed(
                    input,
                    CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
                    EditPlan {
                        title: "Organize imports".into(),
                        edits,
                        target: None,
                    },
                ));
            }
        }
        if !query.compiler.is_empty() || !query.lints.is_empty() {
            next.extend(fixes(
                input,
                view,
                request,
                workspace,
                query,
                Span::new(at, end),
                cancel,
            )?);
        }
        edits::intersect(&mut agreed, next);
    }
    edits::offers(
        input,
        request,
        workspace,
        agreed.unwrap_or_default(),
        cancel,
    )
}

fn fixes(
    input: &SourceFile,
    view: &ProjectView,
    request: &RequestInput<'_>,
    workspace: &WorkspaceInputs,
    query: &ActionQuery,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Vec<Candidate>, String> {
    let requested = |triggers: &[Trigger], code: &str, span: Span| {
        span.start <= selection.end
            && selection.start <= span.end
            && range(input, span).is_some_and(|range| {
                triggers
                    .iter()
                    .any(|trigger| trigger.range == range && trigger.code == code)
            })
    };
    let mut plans = Vec::new();
    if !query.compiler.is_empty() {
        for diagnostic in view
            .diagnostics(input.id(), cancel)
            .map_err(|error| error.to_string())?
        {
            poll(cancel)?;
            if let Some(span) = diagnostic.span
                && requested(&query.compiler, diagnostic.kind.code(), span)
                && input.text().get(span.start..span.end).is_some()
            {
                if request.client.document_changes {
                    let record = view.diagnostic_record(input.id(), &diagnostic, |source| {
                        if workspace.editable(source.id()) {
                            DiagnosticSource::Editable
                        } else {
                            DiagnosticSource::ReadOnly
                        }
                    });
                    if !record.suggestions.is_empty() && record.span == input.span(span) {
                        plans.extend(Candidate::suggestions(record));
                    }
                }
                plans.extend(
                    code_actions::semantic_fixes(view, input, &diagnostic, request.lexical, cancel)
                        .map_err(|error| error.to_string())?
                        .into_iter()
                        .map(|plan| Candidate::indexed(input, CodeActionKind::QUICKFIX, plan)),
                );
            }
        }
    }
    if !query.lints.is_empty() {
        let lints = lint_files(view, [input.id()], cancel)
            .and_then(|evidence| evidence.replay(&Policy::default(), cancel))
            .map_err(|error| error.to_string())?;
        for record in lints {
            poll(cancel)?;
            let Some(span) = record.span else { continue };
            if requested(&query.lints, &record.code, span.range)
                && span.file == input.id()
                && span.revision == input.revision()
                && let Some(plan) =
                    code_actions::unused_suppression(view, input, span.range, &record.code, cancel)
                        .map_err(|error| error.to_string())?
            {
                plans.push(Candidate::indexed(input, CodeActionKind::QUICKFIX, plan));
            }
        }
    }
    Ok(plans)
}

fn poll(cancel: &CancellationToken) -> Result<(), String> {
    cancel.check().map_err(|_| "code action cancelled".into())
}
