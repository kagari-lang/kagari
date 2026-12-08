//! LSP decoding and dispatch over retained semantic or pure text inputs.

mod code_actions;
mod completion;
mod formatting;
mod hover;
pub(crate) mod lifecycle;
mod navigation;
pub(crate) mod refactoring;
mod signature;
mod symbols;
pub(crate) mod workspace_symbols;

use crate::{handlers::lifecycle::ClientFeatures, language};
use kagari_analyzer::lexical_index::LexicalIndex;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::source::SourceFile;
use lsp_types::{
    CodeAction, CodeActionParams, CompletionItem, CompletionParams, DocumentFormattingParams,
    DocumentHighlightParams, DocumentRangeFormattingParams, DocumentSymbolParams,
    FoldingRangeParams, GotoDefinitionParams, HoverParams, ReferenceParams, RenameParams,
    SelectionRangeParams, SignatureHelpParams, TextDocumentPositionParams, Uri,
    request::{
        CodeActionRequest, CodeActionResolveRequest, Completion, DocumentHighlightRequest,
        DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, GotoImplementation,
        GotoImplementationParams, GotoTypeDefinition, GotoTypeDefinitionParams, HoverRequest,
        PrepareRenameRequest, RangeFormatting, References, Rename, Request as RequestMethod,
        ResolveCompletionItem, SelectionRangeRequest, SignatureHelpRequest,
    },
};
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value, to_value};
use std::sync::Arc;

pub(crate) const REFRESH_DECLARATIONS: &str = "kagari/refreshDeclarations";
pub(crate) const RUN_CHECK: &str = "kagari/runCheck";

pub(crate) fn decode<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    from_value(params).map_err(|error| format!("invalid parameters: {error}"))
}

pub(crate) enum DocumentRequest {
    Semantic(SemanticRequest, TextDocumentPositionParams),
    Resolve(Uri, Box<CompletionItem>),
    CodeActions(Box<CodeActionParams>),
    ResolveAction(Uri, Box<CodeAction>),
    Symbols(DocumentSymbolParams),
    Folding(FoldingRangeParams),
    Selection(SelectionRangeParams),
    Formatting(DocumentFormattingParams),
    RangeFormatting(Box<DocumentRangeFormattingParams>),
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
}

pub(crate) struct RequestInput<'a> {
    pub(crate) views: &'a [Arc<ProjectView>],
    pub(crate) lexical: Option<&'a LexicalIndex>,
    pub(crate) client: ClientFeatures,
    pub(crate) workspace: Option<&'a refactoring::WorkspaceInputs>,
}

impl DocumentRequest {
    pub(crate) fn parse(method: &str, params: Value) -> Option<Result<Self, String>> {
        let request = match method {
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
            ResolveCompletionItem::METHOD => decode::<CompletionItem>(params).and_then(|item| {
                Ok(Self::Resolve(
                    completion::resolve_uri(&item)?,
                    Box::new(item),
                ))
            }),
            CodeActionRequest::METHOD => decode(params).map(Box::new).map(Self::CodeActions),
            CodeActionResolveRequest::METHOD => decode::<CodeAction>(params).and_then(|action| {
                Ok(Self::ResolveAction(
                    code_actions::resolve_uri(&action)?,
                    Box::new(action),
                ))
            }),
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
            _ => return None,
        };
        Some(request)
    }

    pub(crate) fn uri(&self) -> &Uri {
        match self {
            Self::Semantic(_, params) => &params.text_document.uri,
            Self::Resolve(uri, _) => uri,
            Self::CodeActions(params) => &params.text_document.uri,
            Self::ResolveAction(uri, _) => uri,
            Self::Symbols(params) => &params.text_document.uri,
            Self::Folding(params) => &params.text_document.uri,
            Self::Selection(params) => &params.text_document.uri,
            Self::Formatting(params) => &params.text_document.uri,
            Self::RangeFormatting(params) => &params.text_document.uri,
        }
    }

    pub(crate) fn is_text_only(&self) -> bool {
        !matches!(
            self,
            Self::Semantic(..)
                | Self::Resolve(..)
                | Self::CodeActions(..)
                | Self::ResolveAction(..)
        )
    }

    pub(crate) fn is_cross_file(&self) -> bool {
        matches!(
            self,
            Self::Semantic(
                SemanticRequest::References(_)
                    | SemanticRequest::Implementation
                    | SemanticRequest::PrepareRename
                    | SemanticRequest::Rename(_),
                _
            )
        )
    }

    pub(crate) fn uses_lexical_index(&self) -> bool {
        self.is_cross_file()
            || matches!(
                self,
                Self::Resolve(..)
                    | Self::CodeActions(..)
                    | Self::ResolveAction(..)
                    | Self::Semantic(SemanticRequest::Completion, _)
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
            Self::Semantic(method, params) => {
                let position = params.position;
                match method {
                    SemanticRequest::Definition => {
                        to_value(language::definition(input, views, position, cancel)?)
                            .map_err(|error| error.to_string())
                    }
                    SemanticRequest::TypeDefinition => {
                        navigation::type_definition(input, views, position, cancel)
                    }
                    SemanticRequest::Highlight => {
                        navigation::highlight(input, views, position, cancel)
                    }
                    SemanticRequest::Hover => hover::run(input, views, position, cancel),
                    SemanticRequest::Signature => signature::run(input, views, position, cancel),
                    SemanticRequest::Completion => {
                        completion::run(input, request, position, cancel)
                    }
                    method => refactoring::run(method, input, request, position, cancel),
                }
            }
            Self::Resolve(_, item) => completion::resolve(input, request, *item, cancel),
            Self::CodeActions(params) => code_actions::run(input, request, *params, cancel),
            Self::ResolveAction(_, action) => {
                code_actions::resolve(input, request, *action, cancel)
            }
            Self::Symbols(_) => symbols::document_symbols(input, cancel),
            Self::Folding(_) => symbols::folding_ranges(input, cancel),
            Self::Selection(params) => symbols::selection_ranges(input, params.positions, cancel),
            Self::Formatting(params) => formatting::run(input, params.options, cancel),
            Self::RangeFormatting(params) => {
                formatting::run_range(input, params.range, params.options, cancel)
            }
        }
    }
}
