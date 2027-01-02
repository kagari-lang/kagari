//! LSP decoding and dispatch over retained semantic or pure text inputs.

mod code_actions;
pub(crate) mod code_lens;
mod completion;
pub(crate) mod formatting;
mod hierarchy;
mod hover;
pub(crate) mod inlay_hints;
pub(crate) mod lifecycle;
mod navigation;
pub(crate) mod refactoring;
pub(crate) mod semantic_tokens;
mod signature;
mod symbols;
mod syntax_edit;
pub(crate) mod workspace_symbols;

use self::{
    code_lens::Resolve as LensResolve, completion::ResolveRequest, semantic_tokens::TokenRequest,
    syntax_edit::SyntaxEdit,
};
use crate::{
    handlers::lifecycle::ClientFeatures,
    language,
    state::{CompletionConfig, ContextVersion, InlayHintConfig},
};
use kagari_analyzer::{lexical_index::LexicalIndex, workspace::module_files::ModuleFiles};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{identity::FileId, source::SourceFile};
use lsp_types::{
    CallHierarchyIncomingCallsParams, CallHierarchyItem, CallHierarchyOutgoingCallsParams,
    CallHierarchyPrepareParams, CodeAction, CodeActionParams, CodeLens, CodeLensParams,
    CompletionItem, CompletionParams, DocumentFormattingParams, DocumentHighlightParams,
    DocumentOnTypeFormattingParams, DocumentRangeFormattingParams, DocumentSymbolParams,
    FoldingRangeParams, GotoDefinitionParams, HoverParams, InlayHintParams, ReferenceParams,
    RenameParams, SelectionRangeParams, SignatureHelpParams, TextDocumentIdentifier,
    TextDocumentPositionParams, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, Uri,
    request::{
        CallHierarchyIncomingCalls, CallHierarchyOutgoingCalls, CallHierarchyPrepare,
        CodeActionRequest, CodeActionResolveRequest, CodeLensRequest, CodeLensResolve, Completion,
        DocumentHighlightRequest, DocumentSymbolRequest, FoldingRangeRequest, Formatting,
        GotoDefinition, GotoImplementation, GotoImplementationParams, GotoTypeDefinition,
        GotoTypeDefinitionParams, HoverRequest, InlayHintRequest, OnTypeFormatting,
        PrepareRenameRequest, RangeFormatting, References, Rename, Request as RequestMethod,
        ResolveCompletionItem, SelectionRangeRequest, SignatureHelpRequest, TypeHierarchyPrepare,
        TypeHierarchySubtypes, TypeHierarchySupertypes,
    },
};
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value, json, to_value};
use std::{
    hash::RandomState,
    ops::Deref,
    sync::{Arc, LazyLock},
};

// Tie issued edits to the producing process and live inputs without retaining lists.
static RESOLVE_STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

pub(crate) const REFRESH_DECLARATIONS: &str = "kagari/refreshDeclarations";
pub(crate) const RUN_CHECK: &str = "kagari/runCheck";

pub(crate) fn decode<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    from_value(params).map_err(|error| format!("invalid parameters: {error}"))
}

pub(crate) enum DocumentRequest {
    CheckRoot(TextDocumentIdentifier),
    Semantic(SemanticRequest, TextDocumentPositionParams),
    Resolve(Box<ResolveRequest>),
    CodeActions(Box<CodeActionParams>),
    ResolveAction(Box<code_actions::ActionResolve>),
    Symbols(DocumentSymbolParams),
    Folding(FoldingRangeParams),
    Selection(SelectionRangeParams),
    SyntaxEdit(SyntaxEdit),
    Formatting(DocumentFormattingParams),
    RangeFormatting(Box<DocumentRangeFormattingParams>),
    OnTypeFormatting(Box<DocumentOnTypeFormattingParams>),
    SemanticTokens(Box<TokenRequest>),
    InlayHints(Box<InlayHintParams>),
    CodeLens(CodeLensParams),
    ResolveLens(Box<LensResolve>),
    IncomingCalls(Uri, Box<CallHierarchyItem>),
    OutgoingCalls(Uri, Box<CallHierarchyItem>),
    Supertypes(Uri, Box<TypeHierarchyItem>),
    Subtypes(Uri, Box<TypeHierarchyItem>),
}

pub(crate) enum SemanticRequest {
    Definition,
    TypeDefinition,
    Highlight,
    Hover,
    Signature,
    Completion,
    References(bool),
    Implementation,
    PrepareRename,
    Rename(String),
    PrepareCallHierarchy,
    PrepareTypeHierarchy,
}

/// Completion edits are issued against one open lifetime and client version,
/// even if the source revision was reused for an identical overlay.
#[derive(Clone, Copy, Default)]
pub(crate) struct CompletionInput {
    pub(crate) config: CompletionConfig,
    pub(crate) open: Option<(u64, i32)>,
}

impl Deref for CompletionInput {
    type Target = CompletionConfig;

    fn deref(&self) -> &Self::Target {
        &self.config
    }
}

pub(crate) struct RequestInput<'a> {
    pub(crate) views: &'a [Arc<ProjectView>],
    pub(crate) owner_versions: &'a [ContextVersion],
    pub(crate) lexical: Option<&'a LexicalIndex>,
    pub(crate) client: ClientFeatures,
    pub(crate) workspace: Option<&'a refactoring::WorkspaceInputs>,
    pub(crate) inlay_hints: InlayHintConfig,
    pub(crate) hint_stamp: Option<u64>,
    pub(crate) code_lens: code_lens::Input,
    pub(crate) completion: CompletionInput,
    pub(crate) format: Option<&'a formatting::Settings>,
    pub(crate) generation: u64,
    pub(crate) open_files: &'a [FileId],
    /// Only package-owned documents may request external module names.
    pub(crate) module_files: Option<&'a ModuleFiles>,
}

impl DocumentRequest {
    pub(crate) fn parse(method: &str, params: Value) -> Option<Result<Self, String>> {
        let request = match method {
            "kagari/checkRoot" => decode(params).map(Self::CheckRoot),
            syntax_edit::JOIN_LINES | syntax_edit::MOVE_ITEM => {
                SyntaxEdit::parse(method, params).map(Self::SyntaxEdit)
            }
            GotoDefinition::METHOD => decode::<GotoDefinitionParams>(params).map(|params| {
                Self::Semantic(
                    SemanticRequest::Definition,
                    params.text_document_position_params,
                )
            }),
            GotoTypeDefinition::METHOD => {
                decode::<GotoTypeDefinitionParams>(params).map(|params| {
                    Self::Semantic(
                        SemanticRequest::TypeDefinition,
                        params.text_document_position_params,
                    )
                })
            }
            DocumentHighlightRequest::METHOD => {
                decode::<DocumentHighlightParams>(params).map(|params| {
                    Self::Semantic(
                        SemanticRequest::Highlight,
                        params.text_document_position_params,
                    )
                })
            }
            HoverRequest::METHOD => decode::<HoverParams>(params).map(|params| {
                Self::Semantic(SemanticRequest::Hover, params.text_document_position_params)
            }),
            SignatureHelpRequest::METHOD => decode::<SignatureHelpParams>(params).map(|params| {
                Self::Semantic(
                    SemanticRequest::Signature,
                    params.text_document_position_params,
                )
            }),
            Completion::METHOD => decode::<CompletionParams>(params).map(|params| {
                Self::Semantic(SemanticRequest::Completion, params.text_document_position)
            }),
            ResolveCompletionItem::METHOD => decode::<CompletionItem>(params)
                .and_then(ResolveRequest::parse)
                .map(Box::new)
                .map(Self::Resolve),
            CodeActionRequest::METHOD => decode(params).map(Box::new).map(Self::CodeActions),
            CodeActionResolveRequest::METHOD => decode::<CodeAction>(params)
                .and_then(code_actions::resolve_request)
                .map(|request| Self::ResolveAction(Box::new(request))),
            References::METHOD => decode::<ReferenceParams>(params).map(|params| {
                Self::Semantic(
                    SemanticRequest::References(params.context.include_declaration),
                    params.text_document_position,
                )
            }),
            GotoImplementation::METHOD => {
                decode::<GotoImplementationParams>(params).map(|params| {
                    Self::Semantic(
                        SemanticRequest::Implementation,
                        params.text_document_position_params,
                    )
                })
            }
            PrepareRenameRequest::METHOD => {
                decode(params).map(|params| Self::Semantic(SemanticRequest::PrepareRename, params))
            }
            Rename::METHOD => decode::<RenameParams>(params).map(|params| {
                Self::Semantic(
                    SemanticRequest::Rename(params.new_name),
                    params.text_document_position,
                )
            }),
            DocumentSymbolRequest::METHOD => decode(params).map(Self::Symbols),
            FoldingRangeRequest::METHOD => decode(params).map(Self::Folding),
            SelectionRangeRequest::METHOD => decode(params).map(Self::Selection),
            Formatting::METHOD => decode(params).map(Self::Formatting),
            RangeFormatting::METHOD => decode(params).map(Box::new).map(Self::RangeFormatting),
            OnTypeFormatting::METHOD => decode(params).map(Box::new).map(Self::OnTypeFormatting),
            InlayHintRequest::METHOD => decode(params).map(Box::new).map(Self::InlayHints),
            CodeLensRequest::METHOD => decode(params).map(Self::CodeLens),
            CodeLensResolve::METHOD => decode::<CodeLens>(params)
                .and_then(LensResolve::decode)
                .map(|resolve| Self::ResolveLens(Box::new(resolve))),
            CallHierarchyPrepare::METHOD => {
                decode::<CallHierarchyPrepareParams>(params).map(|params| {
                    Self::Semantic(
                        SemanticRequest::PrepareCallHierarchy,
                        params.text_document_position_params,
                    )
                })
            }
            TypeHierarchyPrepare::METHOD => {
                decode::<TypeHierarchyPrepareParams>(params).map(|params| {
                    Self::Semantic(
                        SemanticRequest::PrepareTypeHierarchy,
                        params.text_document_position_params,
                    )
                })
            }
            CallHierarchyIncomingCalls::METHOD => {
                decode::<CallHierarchyIncomingCallsParams>(params).and_then(|params| {
                    let item = params.item;
                    Ok(Self::IncomingCalls(
                        hierarchy::anchor_uri(item.data.as_ref(), &item.uri)?,
                        Box::new(item),
                    ))
                })
            }
            CallHierarchyOutgoingCalls::METHOD => {
                decode::<CallHierarchyOutgoingCallsParams>(params).and_then(|params| {
                    let item = params.item;
                    Ok(Self::OutgoingCalls(
                        hierarchy::anchor_uri(item.data.as_ref(), &item.uri)?,
                        Box::new(item),
                    ))
                })
            }
            TypeHierarchySupertypes::METHOD => decode::<TypeHierarchySupertypesParams>(params)
                .and_then(|params| {
                    let item = params.item;
                    Ok(Self::Supertypes(
                        hierarchy::anchor_uri(item.data.as_ref(), &item.uri)?,
                        Box::new(item),
                    ))
                }),
            TypeHierarchySubtypes::METHOD => decode::<TypeHierarchySubtypesParams>(params)
                .and_then(|params| {
                    let item = params.item;
                    Ok(Self::Subtypes(
                        hierarchy::anchor_uri(item.data.as_ref(), &item.uri)?,
                        Box::new(item),
                    ))
                }),
            _ => {
                return TokenRequest::parse(method, params)
                    .map(|parsed| parsed.map(Box::new).map(Self::SemanticTokens));
            }
        };
        Some(request)
    }

    pub(crate) fn uri(&self) -> &Uri {
        match self {
            Self::CheckRoot(document) => &document.uri,
            Self::Semantic(_, params) => &params.text_document.uri,
            Self::Resolve(request) => request.uri(),
            Self::CodeActions(params) => &params.text_document.uri,
            Self::ResolveAction(action) => action.uri(),
            Self::Symbols(params) => &params.text_document.uri,
            Self::Folding(params) => &params.text_document.uri,
            Self::Selection(params) => &params.text_document.uri,
            Self::SyntaxEdit(edit) => &edit.document.uri,
            Self::Formatting(params) => &params.text_document.uri,
            Self::RangeFormatting(params) => &params.text_document.uri,
            Self::OnTypeFormatting(params) => &params.text_document_position.text_document.uri,
            Self::SemanticTokens(request) => request.uri(),
            Self::InlayHints(params) => &params.text_document.uri,
            Self::CodeLens(params) => &params.text_document.uri,
            Self::ResolveLens(resolve) => resolve.uri(),
            Self::IncomingCalls(uri, _)
            | Self::OutgoingCalls(uri, _)
            | Self::Supertypes(uri, _)
            | Self::Subtypes(uri, _) => uri,
        }
    }

    pub(crate) fn needs_editable_document(&self) -> bool {
        self.is_formatting()
            || self.needs_completion_owners()
            || matches!(
                self,
                Self::Semantic(
                    SemanticRequest::PrepareRename | SemanticRequest::Rename(_),
                    _
                ) | Self::CodeActions(..)
                    | Self::ResolveAction(..)
                    | Self::SyntaxEdit(_)
            )
    }

    pub(crate) fn is_text_only(&self) -> bool {
        if let Self::ResolveLens(resolve) = self {
            return !resolve.navigation();
        }
        !matches!(
            self,
            Self::CheckRoot(..)
                | Self::Semantic(..)
                | Self::Resolve(..)
                | Self::CodeActions(..)
                | Self::ResolveAction(..)
                | Self::SemanticTokens(..)
                | Self::InlayHints(..)
                | Self::IncomingCalls(..)
                | Self::OutgoingCalls(..)
                | Self::Supertypes(..)
                | Self::Subtypes(..)
        )
    }

    pub(crate) fn needs_all_contexts(&self) -> bool {
        matches!(
            self,
            Self::Semantic(
                SemanticRequest::References(_)
                    | SemanticRequest::Implementation
                    | SemanticRequest::PrepareRename
                    | SemanticRequest::Rename(_),
                _
            ) | Self::IncomingCalls(..)
                | Self::OutgoingCalls(..)
                | Self::Supertypes(..)
                | Self::Subtypes(..)
        ) || matches!(self, Self::ResolveLens(resolve) if resolve.navigation())
    }

    pub(crate) fn is_code_action(&self) -> bool {
        matches!(self, Self::CodeActions(..) | Self::ResolveAction(..))
    }

    /// Edit targets and hierarchy labels need the workspace graph. Only the
    /// input's owners vote on actions and hierarchy root selection.
    pub(crate) fn needs_workspace_inputs(&self) -> bool {
        self.needs_all_contexts()
            || self.is_code_action()
            || matches!(
                self,
                Self::Semantic(
                    SemanticRequest::Definition
                        | SemanticRequest::PrepareCallHierarchy
                        | SemanticRequest::PrepareTypeHierarchy,
                    _
                )
            )
    }

    pub(crate) fn uses_lexical_index(&self) -> bool {
        self.needs_all_contexts()
            || self.is_code_action()
            || matches!(self, Self::Semantic(SemanticRequest::Completion, _))
    }

    pub(crate) fn needs_completion_owners(&self) -> bool {
        matches!(
            self,
            Self::Resolve(..) | Self::Semantic(SemanticRequest::Completion, _)
        )
    }

    pub(crate) fn needs_owner_versions(&self, client: ClientFeatures) -> bool {
        match self {
            Self::CodeActions(params) => {
                client.document_changes && code_actions::wants_local(params)
            }
            Self::ResolveAction(action) => action.needs_owner_versions(),
            _ => self.needs_completion_owners(),
        }
    }

    pub(crate) fn is_formatting(&self) -> bool {
        matches!(
            self,
            Self::Formatting(_) | Self::RangeFormatting(_) | Self::OnTypeFormatting(_)
        )
    }

    pub(crate) fn run(
        self,
        input: &SourceFile,
        request: &RequestInput<'_>,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let views = request.views;
        match self {
            Self::CheckRoot(document) => {
                let [view] = views else {
                    return Err("root requires one unambiguous project context".into());
                };
                // Publish open cells before claiming a cold root, so the
                // diagnostic worker can complete without waiting for the root.
                let open = view
                    .modules_for_files(request.open_files.iter().copied(), cancel)
                    .map_err(|e| e.to_string())?;
                view.analyze_modules(open.iter().map(|module| module.source().id()), cancel)
                    .map_err(|e| e.to_string())?;
                let verdict = view
                    .check_root(input.id(), cancel)
                    .map_err(|e| format!("root check failed: {e:?}"))?;
                Ok(json!({
                    "uri": document.uri,
                    "revision": verdict.revision,
                    "generation": request.generation,
                    "errors": verdict.errors,
                }))
            }
            Self::Semantic(method, params) => {
                let position = params.position;
                match method {
                    SemanticRequest::Definition => to_value(language::definition(
                        input,
                        views,
                        request.workspace.ok_or("missing definition inputs")?,
                        position,
                        cancel,
                    )?)
                    .map_err(|error| error.to_string()),
                    SemanticRequest::TypeDefinition => {
                        navigation::type_definition(input, views, position, cancel)
                    }
                    SemanticRequest::Highlight => {
                        navigation::highlight(input, views, position, cancel)
                    }
                    SemanticRequest::Hover => hover::run(input, views, position, cancel),
                    SemanticRequest::Signature => signature::run(
                        input,
                        views,
                        position,
                        request.client.signature_label_offsets,
                        cancel,
                    ),
                    SemanticRequest::Completion => {
                        completion::run(input, request, position, cancel)
                    }
                    SemanticRequest::PrepareCallHierarchy => {
                        hierarchy::prepare_call(input, request, position, cancel)
                    }
                    SemanticRequest::PrepareTypeHierarchy => {
                        hierarchy::prepare_type(input, request, position, cancel)
                    }
                    method => refactoring::run(method, input, request, position, cancel),
                }
            }
            Self::Resolve(resolve) => resolve.run(input, request, cancel),
            Self::CodeActions(params) => code_actions::run(input, request, *params, cancel),
            Self::ResolveAction(action) => code_actions::resolve(input, request, *action, cancel),
            Self::Symbols(_) => symbols::document_symbols(input, cancel),
            Self::SyntaxEdit(edit) => edit.run(input, cancel),
            Self::Folding(_) => {
                symbols::folding_ranges(input, request.client.line_folding_only, cancel)
            }
            Self::Selection(params) => symbols::selection_ranges(input, params.positions, cancel),
            Self::Formatting(params) => {
                let options = request
                    .format
                    .expect("format settings captured")
                    .options(params.options)?;
                formatting::run(input, options, cancel)
            }
            Self::RangeFormatting(params) => {
                let options = request
                    .format
                    .expect("format settings captured")
                    .options(params.options)?;
                formatting::run_range(input, params.range, options, cancel)
            }
            Self::OnTypeFormatting(params) => {
                let options = request
                    .format
                    .expect("format settings captured")
                    .options(params.options)?;
                formatting::run_on_type(
                    input,
                    params.text_document_position.position,
                    &params.ch,
                    options,
                    cancel,
                )
            }
            Self::SemanticTokens(_) => unreachable!("tokens support main-owned result history"),
            Self::InlayHints(params) => inlay_hints::run(input, request, params.range, cancel),
            Self::CodeLens(_) => code_lens::run(input, request, cancel),
            Self::ResolveLens(resolve) => resolve.run(input, request, cancel),
            Self::IncomingCalls(_, item) => {
                hierarchy::incoming_calls(input, request, *item, cancel)
            }
            Self::OutgoingCalls(_, item) => {
                hierarchy::outgoing_calls(input, request, *item, cancel)
            }
            Self::Supertypes(_, item) => hierarchy::supertypes(input, request, *item, cancel),
            Self::Subtypes(_, item) => hierarchy::subtypes(input, request, *item, cancel),
        }
    }
}
