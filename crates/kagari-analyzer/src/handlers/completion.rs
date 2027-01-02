//! LSP completion projection and validation of the client-roundtripped resolve data.

mod render;

use crate::{
    handlers::{RESOLVE_STAMPS, RequestInput, lifecycle::CompletionDocs},
    language::{offset, range},
    protocol::source_uri,
    state::{CallableSnippets, ContextVersion},
};
use kagari_analyzer::{
    AnalyzerQueries,
    ide::{
        completion::{
            CompletionCandidate, CompletionKind, CompletionRelevance, Insertion, InsertionStyle,
            agreement::{self, AgreedCompletion, DISPLAYED_DISCOVERIES},
        },
        imports::{ImportRank, SourceEdit},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_sema::{db::ProjectView, declarations::DeclarationId};
use kagari_source::{
    identity::{FileId, FileSpan, Revision},
    source::SourceFile,
};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionList,
    CompletionTextEdit, Documentation, InsertTextFormat, MarkupContent, MarkupKind, Position,
    Range, TextEdit, Uri,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::{
    hash::{BuildHasher, Hash, Hasher},
    slice,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CompletionResolveData {
    uri: Uri,
    file: FileId,
    revision: Revision,
    offset: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<FileSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    documentation_owners: Vec<ModuleIdentity>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    postfix: bool,
    stamp: String,
}

pub(crate) struct ResolveRequest {
    data: CompletionResolveData,
    item: CompletionItem,
}

struct Context<'a> {
    view: &'a ProjectView,
    version: ContextVersion,
}

pub(crate) fn run(
    input: &SourceFile,
    request: &RequestInput<'_>,
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    check_cancel(cancel)?;
    let Some(offset) = offset(input, position) else {
        return Ok(Value::Null);
    };
    let contexts = owner_contexts(request);
    let mut items = Vec::new();
    let mut incomplete = false;
    let style = if !request.client.completion_snippets {
        InsertionStyle::Plain
    } else {
        match request.completion.callable_snippets {
            CallableSnippets::None => InsertionStyle::Templates,
            CallableSnippets::FillArguments => InsertionStyle::Arguments,
            CallableSnippets::AddParentheses => InsertionStyle::Parentheses,
        }
    };
    let views = contexts
        .iter()
        .map(|context| context.view)
        .collect::<Vec<_>>();
    if let Some(completions) = agreement::complete(
        &views,
        input.id(),
        offset,
        request.lexical,
        style,
        request.completion.postfix.enable,
        cancel,
    )
    .map_err(|error| error.to_string())?
    {
        let uri = source_uri(input.name()).ok_or("completion input has no document URI")?;
        let edit_range = replacement_range(input, &completions)?;
        let owner_stamp = owner_stamp(&contexts, request);
        let mut newline = None;
        let modules;
        let visible =
            if let (Some(slot), Some(paths)) = (&completions.module_slot, request.module_files) {
                let prefix = &input.text()[completions.replacement.start..offset];
                let files = slot
                    .discover(paths, prefix, cancel)
                    .map_err(|_| "completion cancelled")?;
                let truncated = files.len() > DISPLAYED_DISCOVERIES;
                modules = files.take(DISPLAYED_DISCOVERIES).collect::<Vec<_>>();
                Visible {
                    items: modules.iter().map(slice::from_ref).collect(),
                    truncated,
                }
            } else {
                select_candidates(&completions.candidates, cancel)?
            };
        incomplete = completions.deferred_matches || visible.truncated;
        let local = visible.items.into_iter().map(|items| (items, None));
        let imported = completions
            .imports
            .iter()
            .map(|(route, items)| (items.as_slice(), Some(route)));
        for (index, (candidates, route)) in local.chain(imported).enumerate() {
            check_cancel(cancel)?;
            let mut data = CompletionResolveData::new(input, &uri, offset);
            data.origin = candidates[0].origin;
            if data.origin.is_some() {
                data.documentation_owners = candidates
                    .iter()
                    .map(|candidate| declaration_owner(candidate.declaration.as_ref()).cloned())
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default();
            }
            let first = &candidates[0];
            let (label, kind) = (&first.label, &first.kind);
            let relevance = candidates
                .iter()
                .map(|candidate| candidate.relevance)
                .max()
                .unwrap_or_default();
            let mut detail = candidates
                .iter()
                .all(|item| item.detail == first.detail)
                .then(|| first.detail.clone())
                .flatten();
            let spelling = first.insertion.as_deref().unwrap_or(label);
            let mut additional_text_edits = None;
            let snippet = match &first.choice {
                Insertion::Plain => None,
                Insertion::Postfix(plan) => {
                    let Some((snippet, deletion)) = render::postfix(
                        input,
                        plan,
                        completions.replacement,
                        request.client.adjusts_indentation,
                    ) else {
                        continue;
                    };
                    data.postfix = true;
                    detail = Some(plan.operation.preview().into());
                    additional_text_edits = Some(vec![deletion]);
                    Some(snippet)
                }
                Insertion::Template(template) => {
                    let separator = newline.get_or_insert_with(|| {
                        render::line_break(
                            input,
                            completions.replacement.start,
                            request.client.adjusts_indentation,
                        )
                    });
                    Some(template.replace('\n', separator))
                }
                Insertion::Apply(arity) => Some(render::type_arguments(spelling, *arity, cancel)?),
                Insertion::Invoke(parameters) => {
                    Some(render::call(spelling, style, parameters, cancel)?)
                }
            };
            let (edit, format) = render::primary_edit(edit_range, spelling, snippet);
            let mut label_details = if !request.client.completion_labels {
                None
            } else if data.postfix {
                Some(CompletionItemLabelDetails {
                    description: detail.clone(),
                    ..Default::default()
                })
            } else {
                detail.as_deref().and_then(render::signature)
            };
            let import = route
                .map(|route| (route.rank, &route.path, route.import.as_ref()))
                .or_else(|| {
                    first
                        .trait_import
                        .as_ref()
                        .map(|(route, rank)| (*rank, &route.path, Some(&route.edit)))
                });
            let sort_text = if data.postfix {
                // Even a discoverable trait method (bucket 4) outranks a rewrite.
                format!("5_{label}")
            } else if let Some((rank, path, edit)) = import {
                // The initial item must stand alone even if its revision expires before resolve.
                if let Some(edit) = edit {
                    additional_text_edits = Some(vec![import_edit(input, edit.clone())?]);
                }
                if request.client.completion_labels {
                    label_details
                        .get_or_insert_with(Default::default)
                        .description = Some(path.clone());
                } else {
                    detail = Some(match detail {
                        Some(signature) => format!("{signature} (from {path})"),
                        None => path.clone(),
                    });
                }
                import_sort_key(rank, label, path)
            } else if completions.module_slot.is_some() {
                format!("{index:04}")
            } else {
                format!("{}_{label}_{:02}", bucket(relevance), *kind as u8)
            };
            let filter = if *kind == CompletionKind::Attribute
                && input.text()[completions.replacement.start..completions.replacement.end]
                    .starts_with('"')
            {
                first.insertion.as_deref().unwrap_or(label)
            } else {
                label
            };
            items.push(data.issue(
                owner_stamp,
                CompletionItem {
                    label: label.clone(),
                    label_details,
                    kind: Some(item_kind(*kind)),
                    detail,
                    filter_text: Some(filter.to_owned()),
                    text_edit: Some(edit),
                    insert_text_format: Some(format),
                    sort_text: Some(sort_text),
                    additional_text_edits,
                    ..CompletionItem::default()
                },
            )?);
        }
    }
    check_cancel(cancel)?;
    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    to_value(CompletionList {
        is_incomplete: incomplete,
        items,
    })
    .map_err(|err| err.to_string())
}

fn import_sort_key(rank: ImportRank, label: &str, path: &str) -> String {
    let (class, end) = match rank {
        ImportRank::Exact => (0, 0),
        ImportRank::Prefix => (1, 0),
        ImportRank::Substring => (2, 0),
        ImportRank::Subsequence(end) => (3, end),
    };
    format!("4_{class}_{end:016x}_{label} {path}")
}

struct Visible<'a> {
    items: Vec<&'a [CompletionCandidate]>,
    truncated: bool,
}

/// Method imports occur only at a dot. Named imports use their own checked
/// paths and never compete for the same slots in one completion list.
fn select_candidates<'a>(
    candidates: &'a [Vec<CompletionCandidate>],
    cancel: &CancellationToken,
) -> Result<Visible<'a>, String> {
    let mut items = Vec::with_capacity(candidates.len());
    let mut methods = Vec::new();
    for group in candidates {
        check_cancel(cancel)?;
        let first = &group[0];
        if let Some((import, rank)) = &first.trait_import {
            methods.push(((*rank, &first.label, &import.path), group.as_slice()));
        } else {
            items.push(group.as_slice());
        }
    }
    let truncated = methods.len() > DISPLAYED_DISCOVERIES;
    methods.sort_unstable_by_key(|(key, _)| *key);
    items.extend(
        methods
            .into_iter()
            .take(DISPLAYED_DISCOVERIES)
            .map(|(_, group)| group),
    );
    Ok(Visible { items, truncated })
}

fn bucket(relevance: CompletionRelevance) -> &'static str {
    match relevance {
        CompletionRelevance::ExpectedNamed => "0_0",
        CompletionRelevance::ExpectedLocal => "0_1",
        CompletionRelevance::Expected => "0_2",
        CompletionRelevance::ExpectedCall => "0_3",
        CompletionRelevance::Local => "1",
        CompletionRelevance::Scope => "2",
        CompletionRelevance::Implicit => "3",
    }
}

impl ResolveRequest {
    pub(crate) fn parse(item: CompletionItem) -> Result<Self, String> {
        let value = item
            .data
            .as_ref()
            .ok_or("missing completion item resolve data")?;
        let data = CompletionResolveData::deserialize(value)
            .map_err(|err| format!("invalid completion item resolve data: {err}"))?;
        Ok(Self { data, item })
    }

    pub(crate) fn uri(&self) -> &Uri {
        &self.data.uri
    }

    pub(crate) fn run(
        self,
        input: &SourceFile,
        request: &RequestInput<'_>,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        check_cancel(cancel)?;
        let Self { data, mut item } = self;
        // Routing has already resolved the URI to this normalized source.
        if data.file != input.id() || data.revision != input.revision() {
            return Err(
                "completion item input no longer matches the current document revision".into(),
            );
        }
        let contexts = owner_contexts(request);
        if contexts.is_empty()
            || (data.postfix && !request.completion.postfix.enable)
            || data.stamp != data.signature(owner_stamp(&contexts, request), &item)
        {
            return Err("completion item identity is invalid or stale".into());
        }
        item.documentation = match request.client.completion_docs {
            CompletionDocs::Disabled => None,
            format => agreed_documentation(&contexts, &data, cancel)?.map(|value| {
                let kind = if matches!(format, CompletionDocs::PlainText) {
                    MarkupKind::PlainText
                } else {
                    MarkupKind::Markdown
                };
                Documentation::MarkupContent(MarkupContent { kind, value })
            }),
        };
        check_cancel(cancel)?;
        to_value(item).map_err(|err| err.to_string())
    }
}

fn owner_contexts<'a>(request: &RequestInput<'a>) -> Vec<Context<'a>> {
    let mut contexts: Vec<_> = request
        .views
        .iter()
        .zip(request.owner_versions)
        .map(|(view, &version)| Context { view, version })
        .collect();
    contexts.sort_unstable_by_key(|context| context.version);
    contexts
}

fn owner_stamp(contexts: &[Context<'_>], request: &RequestInput<'_>) -> u64 {
    let mut hasher = RESOLVE_STAMPS.build_hasher();
    request.completion.open.hash(&mut hasher);

    contexts.len().hash(&mut hasher);
    for context in contexts {
        context.version.0.hash(&mut hasher);
    }
    hasher.finish()
}

fn import_edit(input: &SourceFile, edit: SourceEdit) -> Result<TextEdit, String> {
    let span = range(input, edit.span).ok_or("invalid auto-import insertion span")?;
    Ok(TextEdit::new(span, edit.text))
}

impl CompletionResolveData {
    fn new(input: &SourceFile, uri: &Uri, offset: usize) -> Self {
        Self {
            uri: uri.clone(),
            file: input.id(),
            revision: input.revision(),
            offset,
            origin: None,
            documentation_owners: Vec::new(),
            postfix: false,
            stamp: String::new(),
        }
    }

    fn issue(
        mut self,
        owner_stamp: u64,
        mut item: CompletionItem,
    ) -> Result<CompletionItem, String> {
        self.stamp = self.signature(owner_stamp, &item);
        item.data = Some(to_value(self).map_err(|err| err.to_string())?);
        Ok(item)
    }

    fn signature(&self, owner_stamp: u64, item: &CompletionItem) -> String {
        let origin = self
            .origin
            .map(|site| (site.file, site.revision, site.range.start, site.range.end));
        let mut hasher = RESOLVE_STAMPS.build_hasher();
        (
            owner_stamp,
            self.uri.as_str(),
            self.file,
            self.revision,
            self.offset,
            origin,
            &self.documentation_owners,
            self.postfix,
        )
            .hash(&mut hasher);

        // These protocol types are transparent numeric enums. Their serialized
        // numeric representation also captures values unknown to the server.
        to_value(item.kind)
            .expect("completion kind serializes as an integer")
            .hash(&mut hasher);
        to_value(
            item.insert_text_format
                .unwrap_or(InsertTextFormat::PLAIN_TEXT),
        )
        .expect("completion insert format serializes as an integer")
        .hash(&mut hasher);
        to_value(item.insert_text_mode)
            .expect("completion insert mode serializes as an integer")
            .hash(&mut hasher);
        (
            &item.label,
            &item.detail,
            &item.sort_text,
            &item.filter_text,
            &item.insert_text,
            item.label_details
                .as_ref()
                .map(|label| (&label.detail, &label.description)),
            item.command
                .as_ref()
                .map(|command| (&command.title, &command.command, &command.arguments)),
            &item.commit_characters,
            item.preselect,
            item.deprecated,
            to_value(&item.tags).expect("completion tags serialize as integers"),
        )
            .hash(&mut hasher);
        match item.text_edit.as_ref() {
            None => 0_u8.hash(&mut hasher),
            Some(CompletionTextEdit::Edit(edit)) => {
                (1_u8, edit.range, &edit.new_text).hash(&mut hasher);
            }
            Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                (2_u8, edit.insert, edit.replace, &edit.new_text).hash(&mut hasher);
            }
        }
        item.additional_text_edits
            .as_ref()
            .map(Vec::len)
            .hash(&mut hasher);
        if let Some(edits) = &item.additional_text_edits {
            for edit in edits {
                (edit.range, &edit.new_text).hash(&mut hasher);
            }
        }
        format!("{:016x}", hasher.finish())
    }
}

fn declaration_owner(id: Option<&DeclarationId>) -> Option<&ModuleIdentity> {
    match id? {
        DeclarationId::Definition(id) | DeclarationId::GenericParameter { owner: id, .. } => {
            Some(id.module())
        }
        DeclarationId::Binding(_) => None,
    }
}

fn agreed_documentation(
    contexts: &[Context<'_>],
    data: &CompletionResolveData,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let Some(origin) = data.origin else {
        return Ok(None);
    };
    let mut agreed = None;
    for (context, owner) in contexts.iter().zip(&data.documentation_owners) {
        let documentation = context
            .view
            .queries()
            .declaration_markdown(owner, origin, cancel)
            .map_err(|error| error.to_string())?
            .filter(|docs| !docs.trim().is_empty());
        let Some(documentation) = documentation else {
            return Ok(None);
        };
        if agreed.as_ref().is_some_and(|prev| prev != &documentation) {
            return Ok(None);
        }
        agreed = Some(documentation);
    }
    Ok(agreed)
}

fn replacement_range(input: &SourceFile, completions: &AgreedCompletion) -> Result<Range, String> {
    range(input, completions.replacement).ok_or_else(|| "invalid completion edit range".into())
}

fn item_kind(kind: CompletionKind) -> CompletionItemKind {
    match kind {
        CompletionKind::Binding => CompletionItemKind::VARIABLE,
        CompletionKind::Field => CompletionItemKind::FIELD,
        CompletionKind::Function => CompletionItemKind::FUNCTION,
        CompletionKind::Keyword => CompletionItemKind::KEYWORD,
        CompletionKind::Method => CompletionItemKind::METHOD,
        CompletionKind::Module => CompletionItemKind::MODULE,
        CompletionKind::Struct => CompletionItemKind::STRUCT,
        CompletionKind::Enum => CompletionItemKind::ENUM,
        CompletionKind::Trait => CompletionItemKind::INTERFACE,
        CompletionKind::Variant => CompletionItemKind::ENUM_MEMBER,
        CompletionKind::Const => CompletionItemKind::CONSTANT,
        CompletionKind::Static => CompletionItemKind::VARIABLE,
        CompletionKind::TypeAlias | CompletionKind::Primitive => CompletionItemKind::CLASS,
        CompletionKind::TypeParameter => CompletionItemKind::TYPE_PARAMETER,
        CompletionKind::Attribute => CompletionItemKind::PROPERTY,
        CompletionKind::Stub | CompletionKind::Snippet => CompletionItemKind::SNIPPET,
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    cancel.check().map_err(|_| "completion cancelled".into())
}

#[cfg(test)]
mod tests;
