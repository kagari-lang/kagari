//! LSP code actions, diagnostic admission and revision-bound edit resolution.

mod edits;
#[cfg(test)]
mod tests;

use self::edits::{Candidate, Offer};
use crate::{
    handlers::{RequestInput, refactoring::WorkspaceInputs},
    language::{offset, range},
    protocol::source_name,
};
use kagari_analyzer::ide::{
    code_actions::{self, EditPlan, LintFixes, trait_members::TraitFixes},
    imports::{self, shared::SharedRoutes},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_lint::{lint_files, policy::Policy, registry::LintId};

use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::{FileId, Revision},
    presentation::DiagnosticSource,
    source::SourceFile,
};
use lsp_types::{CodeAction, CodeActionKind, CodeActionParams, NumberOrString, Range, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::collections::HashSet;

pub(crate) struct ActionResolve {
    data: ResolveData,
    action: CodeAction,
}

impl ActionResolve {
    pub(super) fn uri(&self) -> &Uri {
        &self.data.uri
    }

    pub(super) fn needs_owner_versions(&self) -> bool {
        self.data.selector.needs_owner_versions()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResolveData {
    uri: Uri,
    file: FileId,
    revision: Revision,
    selector: Selector,
    stamp: String,
}

#[derive(Default)]
struct ActionQuery {
    range: Range,
    compiler: HashSet<Trigger>,
    lints: HashSet<Trigger>,
    organize: bool,
    refactors: Refactors,
    empty_match: bool,
}

#[derive(Default)]
struct Refactors {
    annotation: bool,
    generate_impl: bool,
    invert_if: bool,
    if_val_to_match: bool,
    extract: bool,
    inline: bool,
}

impl Refactors {
    fn matching(Range { start, end }: Range, only: &[CodeActionKind]) -> Self {
        let all = only.is_empty() || only.contains(&CodeActionKind::REFACTOR);
        let wants = |kind| all || only.contains(&kind);
        let rewrite = wants(CodeActionKind::REFACTOR_REWRITE);
        Self {
            annotation: rewrite,
            generate_impl: rewrite,
            invert_if: rewrite,
            if_val_to_match: rewrite,
            extract: start < end && wants(CodeActionKind::REFACTOR_EXTRACT),
            inline: start.line == end.line && wants(CodeActionKind::REFACTOR_INLINE),
        }
    }

    fn has_local(&self) -> bool {
        self.extract || self.inline || self.generate_impl || self.invert_if || self.if_val_to_match
    }
}

pub(super) fn wants_local(params: &CodeActionParams) -> bool {
    Refactors::matching(
        params.range,
        params.context.only.as_deref().unwrap_or_default(),
    )
    .has_local()
}

// Every offer replays only its own evidence. Copying the complete request
// into each action would multiply the diagnostics by the number of edits.
#[derive(Clone, Deserialize, Serialize, Hash, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Trigger {
    range: Range,
    code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    member_message: Option<String>,
}

impl Trigger {
    fn new(range: Range, code: String, message: impl FnOnce() -> String) -> Self {
        // Sibling members share the impl range, but only some may be renderable.
        // Compare the published message verbatim; never parse it for edit facts.
        let member_message = matches!(code.as_str(), "E0208" | "E0209" | "E0228").then(message);
        Self {
            range,
            code,
            member_message,
        }
    }
}

#[derive(Clone, Deserialize, Serialize, Hash, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
enum Selector {
    Compiler(Trigger),
    MatchArms {
        selection: Range,
        diagnostic: Option<Trigger>,
    },
    Lint(Trigger),
    Annotation(Range),
    GenerateImpl(Range),
    InvertIf(Range),
    IfValToMatch(Range),
    Extract(Range),
    Inline(Range),
    Organize,
}

impl Selector {
    fn needs_owner_versions(&self) -> bool {
        matches!(
            self,
            Self::Extract(_)
                | Self::Inline(_)
                | Self::GenerateImpl(_)
                | Self::InvertIf(_)
                | Self::IfValToMatch(_)
        )
    }

    fn kind(&self) -> CodeActionKind {
        match self {
            Self::Compiler(_) | Self::MatchArms { .. } | Self::Lint(_) => CodeActionKind::QUICKFIX,
            Self::Annotation(_)
            | Self::GenerateImpl(_)
            | Self::InvertIf(_)
            | Self::IfValToMatch(_) => CodeActionKind::REFACTOR_REWRITE,
            Self::Extract(_) => CodeActionKind::REFACTOR_EXTRACT,
            Self::Inline(_) => CodeActionKind::REFACTOR_INLINE,
            Self::Organize => CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
        }
    }

    fn query(&self) -> ActionQuery {
        let mut query = ActionQuery::default();
        match self {
            Self::Compiler(trigger) => {
                query.range = trigger.range;
                query.compiler.insert(trigger.clone());
            }
            Self::MatchArms {
                selection,
                diagnostic,
            } => {
                query.range = *selection;
                if let Some(trigger) = diagnostic {
                    query.compiler.insert(trigger.clone());
                } else {
                    query.empty_match = selection.start == selection.end;
                }
            }
            Self::Lint(trigger) => {
                query.range = trigger.range;
                query.lints.insert(trigger.clone());
            }
            Self::Annotation(range)
            | Self::Extract(range)
            | Self::Inline(range)
            | Self::GenerateImpl(range)
            | Self::InvertIf(range)
            | Self::IfValToMatch(range) => {
                query.range = *range;
                query.refactors = Refactors {
                    annotation: matches!(self, Self::Annotation(_)),
                    generate_impl: matches!(self, Self::GenerateImpl(_)),
                    invert_if: matches!(self, Self::InvertIf(_)),
                    if_val_to_match: matches!(self, Self::IfValToMatch(_)),
                    extract: matches!(self, Self::Extract(_)) && range.start < range.end,
                    inline: matches!(self, Self::Inline(_)) && range.start.line == range.end.line,
                };
            }
            Self::Organize => query.organize = true,
        }
        query
    }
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
        compiler: HashSet::new(),
        lints: HashSet::new(),
        empty_match: false,
        refactors: Refactors::matching(params.range, only),
        organize: only
            .iter()
            .any(|kind| matches!(kind.as_str(), "source" | "source.organizeImports")),
    };
    if only.is_empty() || only.contains(&CodeActionKind::QUICKFIX) {
        query.empty_match = params.range.start == params.range.end;
        for diagnostic in params.context.diagnostics {
            poll(cancel)?;
            if diagnostic.range.start > params.range.end
                || params.range.start > diagnostic.range.end
            {
                continue;
            }
            let Some(NumberOrString::String(code)) = diagnostic.code else {
                continue;
            };
            let trigger = Trigger::new(diagnostic.range, code, || diagnostic.message);
            match diagnostic.source.as_deref() {
                Some("kagari") => query.compiler.insert(trigger),
                Some("kagari-lint") => query.lints.insert(trigger),
                _ => continue,
            };
        }
    }
    let uri = params.text_document.uri;
    let mut actions = Vec::new();
    for Offer {
        mut action,
        stamp,
        selector,
    } in collect(input, request, &uri, &query, cancel)?
    {
        poll(cancel)?;
        if request.client.code_action_edit {
            action.edit = None;
            action.data = Some(
                to_value(ResolveData {
                    uri: uri.clone(),
                    file: input.id(),
                    revision: input.revision(),
                    stamp,
                    selector,
                })
                .map_err(|error| error.to_string())?,
            );
        }
        actions.push(action);
    }
    poll(cancel)?;
    to_value(actions).map_err(|error| error.to_string())
}

pub(super) fn resolve_request(action: CodeAction) -> Result<ActionResolve, String> {
    Ok(ActionResolve {
        data: decode(&action)?,
        action,
    })
}

pub(crate) fn resolve(
    input: &SourceFile,
    request: &RequestInput<'_>,
    ActionResolve { data, action }: ActionResolve,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    if data.file != input.id()
        || data.revision != input.revision()
        || source_name(&data.uri)? != input.name()
    {
        return Err("code action input no longer matches the current document".into());
    }
    if data.selector.needs_owner_versions()
        && (!request.client.code_action_edit || action.edit.is_some() || action.command.is_some())
    {
        return Err("expected a deferred local refactor".into());
    }
    let mut resolved = collect(input, request, &data.uri, &data.selector.query(), cancel)?
        .into_iter()
        .find(|offer| offer.selector == data.selector && offer.matches(&action, &data.stamp))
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
    uri: &Uri,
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
    let selection = Span::new(at, end);
    // Normalized paths route requests, but don't identify the open editor buffer.
    let local = query.refactors.has_local()
        && request.client.document_changes
        && workspace
            .open
            .get(&input.id())
            .is_some_and(|open| open.uri.as_str() == uri.as_str());
    let mut agreed = None;
    let mut routes = (query.empty_match || !query.compiler.is_empty() || !query.lints.is_empty())
        .then(|| SharedRoutes::new(request.views.iter().map(AsRef::as_ref)));
    for (index, view) in request.views.iter().enumerate() {
        poll(cancel)?;
        let mut next = Vec::new();
        if let Some(routes) = &mut routes {
            next.extend(fixes(
                input,
                request,
                workspace,
                (routes, index),
                query,
                selection,
                cancel,
            )?);
        }

        let mut refactor = |selector, plan: Option<EditPlan>| {
            if let Some(plan) = plan {
                next.push(Candidate::indexed(input, selector, plan));
            }
        };
        if query.refactors.annotation {
            refactor(
                Selector::Annotation(query.range),
                code_actions::annotation(view, input, selection, cancel)
                    .map_err(|e| e.to_string())?,
            );
        }
        if local && query.refactors.generate_impl {
            refactor(
                Selector::GenerateImpl(query.range),
                code_actions::generate_impl(view, input, selection, cancel)
                    .map_err(|e| e.to_string())?,
            );
        }
        if local && query.refactors.invert_if {
            refactor(
                Selector::InvertIf(query.range),
                code_actions::invert_if(view, input, selection, cancel)
                    .map_err(|e| e.to_string())?,
            );
        }
        if local && query.refactors.if_val_to_match {
            refactor(
                Selector::IfValToMatch(query.range),
                code_actions::if_val_to_match(view, input, selection, cancel)
                    .map_err(|e| e.to_string())?,
            );
        }
        if local && query.refactors.extract {
            refactor(
                Selector::Extract(query.range),
                code_actions::extract(view, input, selection, cancel).map_err(|e| e.to_string())?,
            );
        }
        if local && query.refactors.inline {
            refactor(
                Selector::Inline(query.range),
                code_actions::inline(view, input, selection, cancel).map_err(|e| e.to_string())?,
            );
        }
        if query.organize {
            let mut edits = Vec::new();
            for module in view.modules_for_file(input.id()) {
                poll(cancel)?;
                edits.extend(imports::organize(module, input));
            }
            if !edits.is_empty() {
                next.push(Candidate::indexed(
                    input,
                    Selector::Organize,
                    EditPlan {
                        title: "Organize imports".into(),
                        edits,
                        target: None,
                    },
                ));
            }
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
    request: &RequestInput<'_>,
    workspace: &WorkspaceInputs,
    (routes, index): (&mut SharedRoutes<'_>, usize),
    query: &ActionQuery,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Vec<Candidate>, String> {
    let view = &request.views[index];
    let selected = |span: Span| {
        if span.start > selection.end || selection.start > span.end {
            return None;
        }
        range(input, span)
    };
    let mut plans = Vec::new();
    let site = if query.empty_match && request.client.document_changes {
        code_actions::empty_match(view, input, selection.start, cancel)
            .map_err(|error| error.to_string())?
    } else {
        None
    };
    // An enclosing scrutinee can cover this caret. Its E0301 never owns
    // an inner empty list, even when that list cannot be filled safely.
    let locked = site.is_some();
    if let Some(plan) = site.and_then(|site| site.plan) {
        plans.push(Candidate::indexed(
            input,
            Selector::MatchArms {
                selection: query.range,
                diagnostic: None,
            },
            plan,
        ));
    }
    let admitted = |trigger: &Trigger| !locked || trigger.code != "E0301";
    let requested = |kind: &DiagnosticKind, span| {
        let trigger = Trigger::new(selected(span)?, kind.code().to_owned(), || kind.to_string());
        (admitted(&trigger) && query.compiler.contains(&trigger)).then_some(trigger)
    };
    if query.compiler.iter().any(admitted) {
        let mut constructors = HashSet::new();
        let diagnostics = view
            .diagnostics(input.id(), cancel)
            .map_err(|error| error.to_string())?;
        let mut members = TraitFixes::default();
        for diagnostic in &diagnostics {
            poll(cancel)?;
            if let Some(span) = diagnostic.span
                && let Some(trigger) = requested(&diagnostic.kind, span)
                && input.text().get(span.start..span.end).is_some()
            {
                // E0222 can appear once per missing field on the same literal.
                // The shared code and range identify a single aggregate repair,
                // both in the original request and on single-trigger replay.
                if matches!(
                    diagnostic.kind,
                    DiagnosticKind::InvalidStructInitializer { .. }
                        | DiagnosticKind::NonExhaustiveEnumMatch { .. }
                ) && (!request.client.document_changes
                    || !constructors.insert((span.start, span.end, diagnostic.kind.code())))
                {
                    continue;
                }
                if request.client.document_changes {
                    let record = view.diagnostic_record(input.id(), diagnostic, |source| {
                        if workspace.editable(source.id()) {
                            DiagnosticSource::Editable
                        } else {
                            DiagnosticSource::ReadOnly
                        }
                    });
                    if !record.suggestions.is_empty() && record.span == input.span(span) {
                        plans.extend(Candidate::suggestions(record, trigger.clone()));
                    }
                }
                if members.record(diagnostic) {
                    continue;
                }
                let selector = if matches!(
                    diagnostic.kind,
                    DiagnosticKind::NonExhaustiveEnumMatch { .. }
                ) {
                    Selector::MatchArms {
                        selection: query.range,
                        diagnostic: Some(trigger),
                    }
                } else {
                    Selector::Compiler(trigger)
                };
                plans.extend(
                    code_actions::semantic_fixes(
                        view,
                        input,
                        diagnostic,
                        imports::Search {
                            lexical: request.lexical,
                            shared: routes.owner(index),
                        },
                        cancel,
                    )
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .map(|plan| Candidate::indexed(input, selector.clone(), plan)),
                );
            }
        }
        for (diagnostic, plan) in members
            .plans(view, input, cancel)
            .map_err(|error| error.to_string())?
        {
            if let Some(span) = diagnostic.span
                && let Some(trigger) = requested(&diagnostic.kind, span)
            {
                plans.push(Candidate::indexed(input, Selector::Compiler(trigger), plan));
            }
        }
    }
    if !query.lints.is_empty() {
        let lints = lint_files(view, [input.id()], cancel)
            .and_then(|evidence| evidence.replay(&Policy::default(), cancel))
            .map_err(|error| error.to_string())?;
        let mut fixes = LintFixes::new(view, input);
        for record in lints {
            poll(cancel)?;
            let Some(span) = record.span else { continue };
            if let Some(range) = selected(span.range)
                && let Some(trigger) =
                    query
                        .lints
                        .get(&Trigger::new(range, record.code.clone(), || record.message))
                && span.file == input.id()
                && span.revision == input.revision()
                && let Some(lint) = LintId::parse(&record.code)
            {
                plans.extend(
                    fixes
                        .plans(span.range, lint, cancel)
                        .map_err(|error| error.to_string())?
                        .into_iter()
                        .map(|plan| {
                            Candidate::indexed(input, Selector::Lint(trigger.clone()), plan)
                        }),
                );
            }
        }
    }
    Ok(plans)
}

fn poll(cancel: &CancellationToken) -> Result<(), String> {
    cancel.check().map_err(|_| "code action cancelled".into())
}
