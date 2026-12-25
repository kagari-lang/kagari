//! LSP completion projection and validation of the client-roundtripped resolve data.

mod render;

use crate::{
    handlers::{RequestInput, lifecycle::CompletionDocs},
    language::{offset, range},
    protocol::source_uri,
    state::{CallableSnippets, ContextVersion},
};
use kagari_analyzer::{
    AnalyzerQueries,
    ide::{
        completion::{
            CompletionCandidate, CompletionKind, CompletionRelevance, ModuleSlot,
            imported_call_parameters,
        },
        imports::{ImportRank, ImportSuggestion, SourceEdit},
    },
    lexical_index::LexicalIndex,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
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
    collections::BTreeMap,
    hash::{BuildHasher, Hash, Hasher, RandomState},
    slice,
    sync::LazyLock,
};

// Authenticate the issued target and edit against the live owners, without
// retaining a candidate list or exposing an analysis-local declaration slot.
static RESOLVE_STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
const DISPLAYED_DISCOVERIES: usize = 64;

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
    stamp: String,
}

pub(crate) struct ResolveRequest {
    data: CompletionResolveData,
    item: CompletionItem,
}

type Label = (String, CompletionKind, Option<DefinitionId>);
type Candidates = BTreeMap<Label, Vec<CompletionCandidate>>;

struct Context<'a> {
    view: &'a ProjectView,
    version: ContextVersion,
}

struct AgreedCompletion {
    replacement: Span,
    // Each candidate retains its own context's logical documentation owner.
    candidates: Candidates,
    module_slot: Option<ModuleSlot>,
    imports: Vec<ImportSuggestion>,
    allow_call: bool,
    deferred_matches: bool,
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
    if let Some(mut completions) =
        agreed_completion(input, &contexts, offset, request.lexical, cancel)?
    {
        let uri = source_uri(input.name()).ok_or("completion input has no document URI")?;
        let edit_range = replacement_range(input, &completions)?;
        let owner_stamp = owner_stamp(&contexts);
        let calls = if request.client.completion_snippets && completions.allow_call {
            request.completion.callable_snippets
        } else {
            CallableSnippets::None
        };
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
        for (index, candidates) in visible.items.into_iter().enumerate() {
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
            let template = first.snippet.as_deref().filter(|_| {
                request.client.completion_snippets
                    && candidates
                        .iter()
                        .all(|candidate| candidate.snippet == first.snippet)
            });
            if *kind == CompletionKind::Snippet && template.is_none() {
                continue;
            }
            let snippet = if let Some(template) = template {
                let separator = newline.get_or_insert_with(|| {
                    render::line_break(
                        input,
                        completions.replacement.start,
                        request.client.adjusts_indentation,
                    )
                });
                Some(template.replace('\n', separator))
            } else {
                render::call(
                    spelling,
                    calls,
                    candidates.iter().map(|item| item.parameters.as_ref()),
                    cancel,
                )?
            };
            let (edit, format) = render::primary_edit(edit_range, spelling, snippet);
            let mut label_details =
                if request.client.completion_labels && first.parameters.is_some() {
                    detail.as_deref().and_then(render::signature)
                } else {
                    None
                };
            let mut additional_text_edits = None;
            let sort_text = if let Some((import, rank)) = &first.trait_import {
                additional_text_edits = Some(vec![import_edit(input, import.edit.clone())?]);
                if request.client.completion_labels {
                    label_details
                        .get_or_insert_with(Default::default)
                        .description = Some(import.path.clone());
                } else {
                    detail = Some(match detail {
                        Some(signature) => format!("{signature} (from {})", import.path),
                        None => import.path.clone(),
                    });
                }
                import_sort_key(*rank, label, &import.path)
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
        incomplete |= completions.imports.len() > DISPLAYED_DISCOVERIES;
        completions.imports.sort_unstable_by(|a, b| {
            (a.rank, &a.label, &a.path, &a.target).cmp(&(b.rank, &b.label, &b.path, &b.target))
        });
        completions.imports.truncate(DISPLAYED_DISCOVERIES);
        for mut suggestion in completions.imports {
            check_cancel(cancel)?;
            let mut data = CompletionResolveData::new(input, &uri, offset);
            data.origin = Some(suggestion.origin);
            data.documentation_owners = vec![suggestion.target.module().clone(); contexts.len()];
            // Clients can filter this list across subsequent edits. The issued
            // revision may expire before resolve, so acceptance must stand alone.
            let additional_text_edits = suggestion
                .import
                .take()
                .map(|edit| import_edit(input, edit))
                .transpose()?
                .map(|edit| vec![edit]);
            let sort_text = Some(import_sort_key(
                suggestion.rank,
                &suggestion.label,
                &suggestion.path,
            ));
            let snippet = if calls == CallableSnippets::None {
                None
            } else {
                let parameters = contexts
                    .iter()
                    .map(|context| {
                        imported_call_parameters(context.view, &suggestion.target, cancel)
                            .map_err(|err| err.to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                render::call(
                    &suggestion.replacement,
                    calls,
                    parameters.iter().map(Option::as_ref),
                    cancel,
                )?
            };
            let (edit, format) = render::primary_edit(edit_range, &suggestion.replacement, snippet);
            let label_details =
                request
                    .client
                    .completion_labels
                    .then(|| CompletionItemLabelDetails {
                        detail: None,
                        description: Some(suggestion.path.clone()),
                    });
            items.push(data.issue(
                owner_stamp,
                CompletionItem {
                    kind: Some(import_kind(&suggestion)),
                    filter_text: Some(suggestion.label.clone()),
                    label: suggestion.label,
                    detail: label_details.is_none().then_some(suggestion.path),
                    label_details,
                    text_edit: Some(edit),
                    insert_text_format: Some(format),
                    sort_text,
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
    candidates: &'a Candidates,
    cancel: &CancellationToken,
) -> Result<Visible<'a>, String> {
    let mut items = Vec::with_capacity(candidates.len());
    let mut methods = Vec::new();
    for group in candidates.values() {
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
        if contexts.is_empty() || data.stamp != data.signature(owner_stamp(&contexts), &item) {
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

fn owner_stamp(contexts: &[Context<'_>]) -> u64 {
    let mut hasher = RESOLVE_STAMPS.build_hasher();
    contexts.len().hash(&mut hasher);
    for context in contexts {
        context.version.0.hash(&mut hasher);
    }
    hasher.finish()
}

fn agreed_completion(
    input: &SourceFile,
    contexts: &[Context<'_>],
    offset: usize,
    lexical: Option<&LexicalIndex>,
    cancel: &CancellationToken,
) -> Result<Option<AgreedCompletion>, String> {
    let mut agreed: Option<AgreedCompletion> = None;
    for context in contexts {
        let Some(list) = context
            .view
            .queries()
            .completion(input.id(), offset, lexical, cancel)
            .map_err(|err| err.to_string())?
        else {
            return Ok(None);
        };
        let mut unique = BTreeMap::new();
        for candidate in list.candidates {
            check_cancel(cancel)?;
            unique
                .entry((
                    candidate.label.clone(),
                    candidate.kind,
                    candidate
                        .trait_import
                        .as_ref()
                        .map(|(import, _)| import.target.clone()),
                ))
                .and_modify(|it| *it = None)
                .or_insert(Some(candidate));
        }
        if let Some(prior) = &mut agreed {
            let same_slot = match (&mut prior.module_slot, list.module_slot) {
                (Some(prior), Some(slot)) => prior.agree(slot),
                (None, None) => true,
                _ => false,
            };
            if prior.replacement != list.replacement || !same_slot {
                return Ok(None);
            }
            prior.allow_call &= list.allow_call;
            prior.deferred_matches |= list.deferred_matches;
            prior.imports.retain(|suggestion| {
                list.imports
                    .binary_search_by(|candidate| {
                        (&candidate.label, &candidate.target)
                            .cmp(&(&suggestion.label, &suggestion.target))
                    })
                    .is_ok_and(|index| &list.imports[index] == suggestion)
            });
            prior.candidates.retain(|label, candidates| {
                let Some(next) = unique.remove(label).flatten() else {
                    return false;
                };
                if !same_target(&candidates[0], &next) {
                    return false;
                }
                candidates.push(next);
                true
            });
        } else {
            agreed = Some(AgreedCompletion {
                replacement: list.replacement,
                module_slot: list.module_slot,
                candidates: unique
                    .into_iter()
                    .filter_map(|(label, candidate)| Some((label, vec![candidate?])))
                    .collect(),
                imports: list.imports,
                allow_call: list.allow_call,
                deferred_matches: list.deferred_matches,
            });
        }
    }
    check_cancel(cancel)?;
    Ok(agreed)
}

fn import_edit(input: &SourceFile, edit: SourceEdit) -> Result<TextEdit, String> {
    let span = range(input, edit.span).ok_or("invalid auto-import insertion span")?;
    Ok(TextEdit::new(span, edit.text))
}

fn import_kind(suggestion: &ImportSuggestion) -> CompletionItemKind {
    match suggestion.target.kind() {
        Some(DefinitionKind::Function) => CompletionItemKind::FUNCTION,
        Some(DefinitionKind::Struct | DefinitionKind::NativeType | DefinitionKind::HostType) => {
            CompletionItemKind::STRUCT
        }
        Some(DefinitionKind::Trait) => CompletionItemKind::INTERFACE,
        Some(DefinitionKind::Enum) => CompletionItemKind::ENUM,
        Some(DefinitionKind::Variant) => CompletionItemKind::ENUM_MEMBER,
        Some(DefinitionKind::Const) => CompletionItemKind::CONSTANT,
        _ => CompletionItemKind::VARIABLE,
    }
}

fn same_target(a: &CompletionCandidate, b: &CompletionCandidate) -> bool {
    a.insertion == b.insertion
        && a.trait_import == b.trait_import
        && (a.trait_import.is_none() || a.declaration == b.declaration)
        && match (a.origin, b.origin) {
            (Some(a), Some(b)) => a == b,
            (None, None) => a.declaration == b.declaration,
            _ => false,
        }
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
mod tests {
    use super::{ResolveRequest, run as complete_request};
    use crate::{handlers::RequestInput, protocol::source_name, state::ContextVersion};
    use kagari_analyzer::AnalyzerQueries;
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{ModuleIdentity, PackageId},
    };
    use kagari_core_source::include_foundation;
    use kagari_sema::db::{ProjectView, SemanticDb};
    use kagari_source::{
        package::{PackageEnvironment, PackageScope},
        source::SourceFile,
        source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
    };
    use lsp_types::{
        CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, Documentation,
        MarkupContent, MarkupKind, Position, Range, TextEdit, Uri,
    };
    use serde_json::{Value, from_value, to_value};
    use std::sync::Arc;

    const ITEMS: &str = include_str!("../../tests/fixtures/lsp/completion-items.kgr");
    const SCOPE: &str = include_str!("../../tests/fixtures/lsp/completion-scope.kgr");
    const CONTEXT: &str = include_str!("../../tests/fixtures/lsp/completion-context.kgr");
    const DEPENDENCY: &str = include_str!("../../tests/fixtures/lsp/completion-dependency.kgr");

    fn run(
        input: &SourceFile,
        views: &[Arc<ProjectView>],
        position: Position,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        complete_request(
            input,
            &request(views, &[ContextVersion(1)]),
            position,
            cancel,
        )
    }

    fn resolve(
        input: &SourceFile,
        views: &[Arc<ProjectView>],
        item: CompletionItem,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        ResolveRequest::parse(item)?.run(input, &request(views, &[ContextVersion(1)]), cancel)
    }

    fn request<'a>(
        views: &'a [Arc<ProjectView>],
        versions: &'a [ContextVersion],
    ) -> RequestInput<'a> {
        RequestInput {
            open_files: &[],
            module_files: None,
            views,
            owner_versions: versions,
            lexical: None,
            client: Default::default(),
            workspace: None,
            inlay_hints: Default::default(),
            code_lens: Default::default(),
            completion: Default::default(),
            format: None,
            generation: 0,
        }
    }

    #[test]
    fn completion_resolve_round_trips_uri_and_hydrates_only_the_issued_item() {
        for (uri, expected) in [
            (
                "FILE://localhost/C:/work/./completion%25.kgr",
                "file:///c:/work/completion%25.kgr",
            ),
            (
                "Untitled:Folder/../Completion%2fkgr?q#Frag",
                "untitled:Folder/../Completion%2fkgr?q#Frag",
            ),
        ] {
            let cancel = CancellationToken::default();
            let uri: Uri = uri.parse().unwrap();
            let mut sources = SourceDatabase::default();
            let name = source_name(&uri).unwrap();
            let id = sources
                .set(&name, ITEMS.into(), SourceLayer::Overlay)
                .unwrap();
            let snapshot = sources.snapshot();
            let input = snapshot.file(id).unwrap();
            let view = analyze(snapshot.clone());
            let views = [view];
            let line = u32::try_from(
                ITEMS
                    .lines()
                    .position(|line| line.contains("items.length"))
                    .unwrap(),
            )
            .unwrap();
            // The CJK character is one UTF-16 unit, and the emoji is two.
            assert!(
                run(input, &views, Position::new(line, 21), &cancel)
                    .unwrap()
                    .is_null()
            );
            let list = complete(input, &views, Position::new(line, 33));
            assert!(!list.is_incomplete);
            let mut fields = list.items.iter().filter(|item| item.label == "length");
            let item = fields.next().expect("the length field");
            assert!(fields.next().is_none());
            assert!(list.items.iter().any(|item| item.label == "measure"));
            assert_eq!(item.kind, Some(CompletionItemKind::FIELD));
            assert_eq!(
                item.text_edit,
                Some(CompletionTextEdit::Edit(TextEdit::new(
                    Range::new(Position::new(line, 31), Position::new(line, 37)),
                    "length".into(),
                )))
            );
            assert!(item.documentation.is_none());
            let request = ResolveRequest::parse(item.clone()).unwrap();
            let routed_uri = request.uri();
            assert_eq!(routed_uri.as_str(), expected);
            assert_eq!(sources.file_id(&source_name(routed_uri).unwrap()), Some(id));

            // Recreate the same inputs with no prepared semantic queries. The
            // Resolve handler reads the issued declaration's syntax directly.
            let resolve_views = [analyze(snapshot.clone())];
            assert!(resolve_views[0].signature_reuse().is_none());
            let mut resolved: CompletionItem =
                from_value(resolve(input, &resolve_views, item.clone(), &cancel).unwrap()).unwrap();
            assert!(resolve_views[0].signature_reuse().is_none());
            assert_eq!(
                resolved.documentation.take(),
                Some(Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: "The **first** stored value.".into(),
                }))
            );
            assert_eq!(&resolved, item);

            let mut tampered = item.clone();
            tampered.label = "measure".into();
            assert!(
                resolve(input, &views, tampered, &cancel)
                    .unwrap_err()
                    .contains("identity")
            );
            let mut tampered = item.clone();
            let mut data = ResolveRequest::parse(item.clone()).unwrap().data;
            data.offset -= 1; // Same label and edit range are still offered here.
            tampered.data = Some(to_value(data).unwrap());
            assert!(
                resolve(input, &views, tampered, &cancel)
                    .unwrap_err()
                    .contains("identity")
            );
            let mut malformed = item.clone();
            malformed.data = None;
            assert!(
                matches!(ResolveRequest::parse(malformed), Err(error) if error.contains("missing"))
            );

            let mut tampered = item.clone();
            tampered.text_edit = Some(CompletionTextEdit::Edit(TextEdit::new(
                Range::new(Position::new(line, 31), Position::new(line, 37)),
                "different_text".into(),
            )));
            assert!(
                resolve(input, &views, tampered, &cancel)
                    .unwrap_err()
                    .contains("identity")
            );

            let mut changed_text = ITEMS.to_owned();
            changed_text.push('\n');
            sources
                .set(&name, changed_text, SourceLayer::Overlay)
                .unwrap();
            let changed = sources.snapshot();
            let changed_view = analyze(changed.clone());
            assert!(
                resolve(
                    changed.file(id).unwrap(),
                    &[changed_view],
                    item.clone(),
                    &cancel
                )
                .unwrap_err()
                .contains("document revision")
            );
            cancel.cancel();
            assert!(
                resolve(input, &views, item.clone(), &cancel)
                    .unwrap_err()
                    .contains("cancelled")
            );
        }
    }

    #[test]
    fn derived_method_resolves_core_docs_from_the_issued_request_site() {
        const MODEL: &str = include_str!("../../tests/fixtures/lsp/derive-model.kgr");
        const CLIENT: &str = include_str!("../../tests/fixtures/lsp/derive-client.kgr");
        let mut sources = SourceDatabase::default();
        sources
            .bind_module("/model.kgr", ModuleIdentity::new("pkg", ["model"]).unwrap())
            .unwrap();
        sources
            .bind_module("/lib.kgr", ModuleIdentity::root("pkg"))
            .unwrap();
        let model = sources
            .set("/model.kgr", MODEL.into(), SourceLayer::Base)
            .unwrap();
        let file = sources
            .set("/lib.kgr", CLIENT.into(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = sources.snapshot();
        let input = snapshot.file(file).unwrap();
        let views = [analyze(snapshot.clone())];
        let line = CLIENT
            .lines()
            .position(|line| line.contains("value.hash()"))
            .unwrap();
        let item = complete(input, &views, Position::new(line as u32, 11))
            .items
            .into_iter()
            .find(|item| item.label == "hash")
            .unwrap();
        assert!(item.documentation.is_none());
        let issued = ResolveRequest::parse(item.clone())
            .unwrap()
            .data
            .origin
            .unwrap();
        assert_eq!(issued.file, model);
        assert_eq!(&MODEL[issued.range.start..issued.range.end], "Hash");
        let hydrated = resolve(input, &views, item, &Default::default()).unwrap();
        assert!(
            hydrated["documentation"]["value"]
                .as_str()
                .is_some_and(|text| text.contains("Returns this value's hash code")),
            "{hydrated}"
        );
    }

    #[test]
    fn completion_resolve_identifies_shadowed_bindings_by_authored_site() {
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("/binding.kgr", SCOPE.into(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = sources.snapshot();
        let input = snapshot.file(file).unwrap();
        let views = [analyze(snapshot.clone())];
        let cursor = Position::new(4, 12);
        let list = complete(input, &views, cursor);
        let mut bindings = list.items.iter().filter(|item| item.label == "candidate");
        let item = bindings.next().expect("the visible candidate binding");
        assert!(bindings.next().is_none());
        let request = ResolveRequest::parse(item.clone()).unwrap();
        let origin = request.data.origin.unwrap();
        assert_eq!(origin.range.start, SCOPE.find("candidate = 1").unwrap());

        let independently_lowered = analyze(snapshot.clone());
        let declaration = |view: &ProjectView| {
            let list = view
                .queries()
                .completion(file, request.data.offset, None, &Default::default())
                .unwrap()
                .unwrap();
            list.candidates
                .into_iter()
                .find(|candidate| candidate.label == "candidate")
                .expect("candidate binding at the original cursor")
                .declaration
        };
        assert_ne!(declaration(&views[0]), declaration(&independently_lowered));
        let result: CompletionItem = from_value(
            resolve(
                input,
                &[independently_lowered],
                item.clone(),
                &Default::default(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(&result, item);
    }

    #[test]
    fn completion_does_not_choose_a_same_named_member_from_conflicting_contexts() {
        let mut sources = SourceDatabase::default();
        for (name, package, text) in [
            ("/editor.kgr", "app", CONTEXT),
            ("/left.kgr", "left", DEPENDENCY),
            ("/right.kgr", "right", DEPENDENCY),
        ] {
            sources
                .bind_module(name, ModuleIdentity::root(package))
                .unwrap();
            sources
                .set(name, text.into(), SourceLayer::Overlay)
                .unwrap();
        }
        let file = sources.file_id("/editor.kgr").unwrap();
        let snapshot = sources.snapshot();
        let input = snapshot.file(file).unwrap();
        let left = analyze(with_alias(&snapshot, "left"));
        let right = analyze(with_alias(&snapshot, "right"));
        let cursor = Position::new(1, 10);
        let left_items = complete(input, std::slice::from_ref(&left), cursor).items;
        let right_items = complete(input, std::slice::from_ref(&right), cursor).items;
        for items in [&left_items, &right_items] {
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].label, "length");
            assert_eq!(items[1].label, "measure");
            assert_eq!(
                items[1].additional_text_edits.as_ref().unwrap()[0].new_text,
                "use dep::Measure as _;\n"
            );
        }
        let right_request = request(std::slice::from_ref(&right), &[ContextVersion(2)]);
        let cancel = CancellationToken::default();
        assert!(
            ResolveRequest::parse(left_items[0].clone())
                .unwrap()
                .run(input, &right_request, &cancel)
                .unwrap_err()
                .contains("identity")
        );
        let views = [left.clone(), right];
        let versions = [ContextVersion(1), ContextVersion(2)];
        let list: CompletionList = from_value(
            complete_request(input, &request(&views, &versions), cursor, &cancel).unwrap(),
        )
        .unwrap();
        assert!(list.items.is_empty());

        // Both owners agree until exactly one changes its dependency selection.
        // Reordering the original owners must preserve the issued target.
        let second_left = analyze(with_alias(&snapshot, "left"));
        let equivalent = [left.clone(), second_left.clone()];
        let list: CompletionList = from_value(
            complete_request(input, &request(&equivalent, &versions), cursor, &cancel).unwrap(),
        )
        .unwrap();
        assert_eq!(list.items.len(), 2);
        let item = &list.items[1];
        assert_eq!(item.label, "measure");
        assert_eq!(
            item.additional_text_edits,
            left_items[1].additional_text_edits
        );
        let reordered = [second_left, left];
        let reversed_versions = [versions[1], versions[0]];
        let response: CompletionItem = from_value(
            ResolveRequest::parse(item.clone())
                .unwrap()
                .run(input, &request(&reordered, &reversed_versions), &cancel)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(response.label, item.label);
        assert_eq!(response.text_edit, item.text_edit);
        let changed = [versions[0], ContextVersion(3)];
        assert!(
            ResolveRequest::parse(item.clone())
                .unwrap()
                .run(input, &request(&views, &changed), &cancel)
                .unwrap_err()
                .contains("identity")
        );
    }

    fn complete(
        input: &SourceFile,
        views: &[Arc<ProjectView>],
        cursor: Position,
    ) -> CompletionList {
        from_value(run(input, views, cursor, &Default::default()).unwrap()).unwrap()
    }

    fn analyze(snapshot: SourceSnapshot) -> Arc<ProjectView> {
        let cancel = CancellationToken::default();
        let snapshot = include_foundation(snapshot, &cancel).unwrap();
        Arc::new(SemanticDb::default().snapshot(snapshot, &cancel).unwrap())
    }

    fn with_alias(snapshot: &SourceSnapshot, dependency: &str) -> SourceSnapshot {
        let app = PackageScope {
            dependency_aliases: [("dep".into(), PackageId::new(dependency))].into(),
            ..PackageScope::default()
        };
        let packages = PackageEnvironment::from_projection(
            [
                (PackageId::new("app"), app),
                (PackageId::new("left"), PackageScope::default()),
                (PackageId::new("right"), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap();
        snapshot.clone().with_packages(packages)
    }
}
