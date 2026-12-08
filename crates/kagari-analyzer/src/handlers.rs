//! LSP decoding and dispatch over retained semantic or pure text inputs.

mod completion;
mod formatting;
mod hover;
pub(crate) mod lifecycle;
mod navigation;
mod signature;
mod symbols;

use crate::language;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::source::SourceFile;
use lsp_types::{
    CompletionItem, CompletionParams, DocumentFormattingParams, DocumentHighlightParams,
    DocumentRangeFormattingParams, DocumentSymbolParams, FoldingRangeParams, GotoDefinitionParams,
    HoverParams, SelectionRangeParams, SignatureHelpParams, TextDocumentPositionParams, Uri,
    request::{
        Completion, DocumentHighlightRequest, DocumentSymbolRequest, FoldingRangeRequest,
        Formatting, GotoDefinition, GotoTypeDefinition, GotoTypeDefinitionParams, HoverRequest,
        RangeFormatting, Request as RequestMethod, ResolveCompletionItem, SelectionRangeRequest,
        SignatureHelpRequest,
    },
};
use serde::de::DeserializeOwned;
use serde_json::{Value, from_value, to_value};
use std::sync::Arc;

pub(crate) const REFRESH_DECLARATIONS: &str = "kagari/refreshDeclarations";

pub(crate) fn decode<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    from_value(params).map_err(|error| format!("invalid parameters: {error}"))
}

pub(crate) enum DocumentRequest {
    Semantic(SemanticRequest, TextDocumentPositionParams),
    Resolve(Uri, Box<CompletionItem>),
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
            Self::Symbols(params) => &params.text_document.uri,
            Self::Folding(params) => &params.text_document.uri,
            Self::Selection(params) => &params.text_document.uri,
            Self::Formatting(params) => &params.text_document.uri,
            Self::RangeFormatting(params) => &params.text_document.uri,
        }
    }

    pub(crate) fn is_text_only(&self) -> bool {
        !matches!(self, Self::Semantic(..) | Self::Resolve(..))
    }

    pub(crate) fn run(
        self,
        input: &SourceFile,
        views: &[Arc<ProjectView>],
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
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
                    SemanticRequest::Completion => completion::run(input, views, position, cancel),
                }
            }
            Self::Resolve(_, item) => completion::resolve(input, views, *item, cancel),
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
