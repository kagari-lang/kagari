//! Initialization parameters and advertised LSP capabilities.

use crate::{handlers::code_lens::Commands, protocol::local_file_path};
use lsp_types::{
    CallHierarchyServerCapability, CodeActionKind, CodeActionOptions, CodeActionProviderCapability,
    CodeLensOptions, CompletionOptions, CompletionOptionsCompletionItem, DiagnosticTag,
    DocumentOnTypeFormattingOptions, FileOperationFilter, FileOperationPattern,
    FileOperationRegistrationOptions, FoldingRangeProviderCapability, HoverProviderCapability,
    ImplementationProviderCapability, InitializeParams, InitializeResult, InlayHintOptions,
    InlayHintServerCapabilities, InsertTextMode, MarkupKind, OneOf, PositionEncodingKind,
    RenameOptions, SelectionRangeProviderCapability, SemanticTokensServerCapabilities,
    ServerCapabilities, ServerInfo, SignatureHelpOptions, TextDocumentSyncKind,
    TextDocumentSyncOptions, TextDocumentSyncSaveOptions, TypeDefinitionProviderCapability,
    WorkspaceFileOperationsServerCapabilities, WorkspaceFoldersServerCapabilities,
    WorkspaceServerCapabilities,
};
use serde_json::{Value, json, to_value};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    Uninitialized,
    AwaitingInitialized,
    Running,
    Shutdown,
}

#[derive(Clone, Copy, Default)]
pub(crate) enum CompletionDocs {
    #[default]
    Markdown,
    PlainText,
    Disabled,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ClientFeatures {
    pub(crate) completion_docs: CompletionDocs,
    pub(crate) completion_snippets: bool,
    pub(crate) completion_labels: bool,
    pub(crate) signature_label_offsets: bool,
    pub(crate) adjusts_indentation: bool,
    pub(crate) code_action_edit: bool,
    pub(crate) document_changes: bool,
    pub(crate) inlay_edit: bool,
    pub(crate) unused_tag: bool,
    pub(crate) line_folding_only: bool,
    pub(crate) refresh_inlay_hints: bool,
    pub(crate) refresh_code_lenses: bool,
    pub(crate) commands: Commands,
}

impl ClientFeatures {
    pub(crate) fn from_initialize(params: &InitializeParams) -> Self {
        let text = params.capabilities.text_document.as_ref();
        let workspace = params.capabilities.workspace.as_ref();
        let lists = text.and_then(|text| text.completion.as_ref());
        let completion = lists.and_then(|cap| cap.completion_item.as_ref());
        Self {
            // Without resolveSupport, documentation and detail are the two
            // original lazy properties. An explicit property list takes precedence.
            completion_docs: match completion {
                Some(item)
                    if item.resolve_support.as_ref().is_some_and(|support| {
                        !support.properties.iter().any(|key| key == "documentation")
                    }) =>
                {
                    CompletionDocs::Disabled
                }
                Some(item) => match item.documentation_format.as_deref() {
                    Some([MarkupKind::PlainText, ..]) => CompletionDocs::PlainText,
                    Some([]) => CompletionDocs::Disabled,
                    _ => CompletionDocs::Markdown,
                },
                None => CompletionDocs::Markdown,
            },
            completion_snippets: completion.is_some_and(|item| item.snippet_support == Some(true)),
            completion_labels: completion
                .is_some_and(|item| item.label_details_support == Some(true)),
            signature_label_offsets: text
                .and_then(|text| text.signature_help.as_ref())
                .and_then(|help| help.signature_information.as_ref())
                .and_then(|info| info.parameter_information.as_ref())
                .is_some_and(|params| params.label_offset_support == Some(true)),
            adjusts_indentation: lists.is_some_and(|cap| {
                cap.insert_text_mode == Some(InsertTextMode::ADJUST_INDENTATION)
            }),
            code_action_edit: text
                .and_then(|text| text.code_action.as_ref())
                .filter(|cap| cap.data_support == Some(true))
                .and_then(|cap| cap.resolve_support.as_ref())
                .is_some_and(|resolve| resolve.properties.iter().any(|p| p == "edit")),
            document_changes: workspace
                .and_then(|workspace| workspace.workspace_edit.as_ref())
                .is_some_and(|edit| edit.document_changes == Some(true)),
            unused_tag: text
                .and_then(|text| text.publish_diagnostics.as_ref())
                .and_then(|diagnostics| diagnostics.tag_support.as_ref())
                .is_some_and(|tags| tags.value_set.contains(&DiagnosticTag::UNNECESSARY)),
            line_folding_only: text
                .and_then(|text| text.folding_range.as_ref())
                .is_some_and(|cap| cap.line_folding_only == Some(true)),
            inlay_edit: text
                .and_then(|text| text.inlay_hint.as_ref())
                .and_then(|hint| hint.resolve_support.as_ref())
                .is_some_and(|support| support.properties.iter().any(|name| name == "textEdits")),
            refresh_inlay_hints: workspace
                .and_then(|workspace| workspace.inlay_hint.as_ref())
                .is_some_and(|cap| cap.refresh_support == Some(true)),
            commands: Commands::negotiate(params.capabilities.experimental.as_ref()),
            refresh_code_lenses: workspace
                .and_then(|workspace| workspace.code_lens.as_ref())
                .is_some_and(|cap| cap.refresh_support == Some(true)),
        }
    }
}

#[allow(deprecated)] // Clients predating workspace folders may send rootUri/rootPath.
pub(crate) fn roots(params: InitializeParams, cwd: &Path) -> Vec<PathBuf> {
    if let Some(folders) = params.workspace_folders {
        return folders
            .into_iter()
            .filter_map(|folder| local_file_path(&folder.uri))
            .collect();
    }
    vec![
        params
            .root_uri
            .as_ref()
            .and_then(local_file_path)
            .or_else(|| {
                params
                    .root_path
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
            })
            .unwrap_or_else(|| cwd.to_path_buf()),
    ]
}

pub(crate) fn watch_support(params: &InitializeParams) -> Option<bool> {
    params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|ws| ws.did_change_watched_files.as_ref())
        .filter(|cap| cap.dynamic_registration == Some(true))
        .map(|cap| cap.relative_pattern_support == Some(true))
}

pub(crate) fn capabilities(
    client: ClientFeatures,
    semantic_tokens: Option<SemanticTokensServerCapabilities>,
) -> Value {
    let result = InitializeResult {
        capabilities: ServerCapabilities {
            position_encoding: Some(PositionEncodingKind::UTF16),
            experimental: Some(json!({"kagari": {"joinLines": true, "moveItem": true}})),
            definition_provider: Some(OneOf::Left(true)),
            implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
            references_provider: Some(OneOf::Left(true)),
            rename_provider: Some(OneOf::Right(RenameOptions {
                prepare_provider: Some(true),
                work_done_progress_options: Default::default(),
            })),
            workspace_symbol_provider: Some(OneOf::Left(true)),
            code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
                code_action_kinds: Some(vec![
                    CodeActionKind::QUICKFIX,
                    CodeActionKind::REFACTOR_REWRITE,
                    CodeActionKind::REFACTOR_EXTRACT,
                    CodeActionKind::REFACTOR_INLINE,
                    CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
                ]),
                resolve_provider: Some(true),
                ..Default::default()
            })),
            type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
            call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
            semantic_tokens_provider: semantic_tokens,
            inlay_hint_provider: Some(if client.inlay_edit {
                OneOf::Right(InlayHintServerCapabilities::Options(InlayHintOptions {
                    resolve_provider: Some(true),
                    ..Default::default()
                }))
            } else {
                OneOf::Left(true)
            }),
            code_lens_provider: Some(CodeLensOptions {
                resolve_provider: Some(true),
            }),
            document_highlight_provider: Some(OneOf::Left(true)),
            hover_provider: Some(HoverProviderCapability::Simple(true)),
            completion_provider: Some(CompletionOptions {
                resolve_provider: Some(true),
                completion_item: Some(CompletionOptionsCompletionItem {
                    label_details_support: Some(true),
                }),
                trigger_characters: Some(vec![".".into(), ":".into()]),
                ..Default::default()
            }),
            signature_help_provider: Some(SignatureHelpOptions {
                trigger_characters: Some(vec!["(".into(), ",".into(), "<".into()]),
                ..Default::default()
            }),
            document_symbol_provider: Some(OneOf::Left(true)),
            folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
            selection_range_provider: Some(SelectionRangeProviderCapability::Simple(true)),
            document_formatting_provider: Some(OneOf::Left(true)),
            document_range_formatting_provider: Some(OneOf::Left(true)),
            document_on_type_formatting_provider: Some(DocumentOnTypeFormattingOptions {
                first_trigger_character: ";".into(),
                more_trigger_character: Some(vec!["}".into()]),
            }),
            text_document_sync: Some(
                TextDocumentSyncOptions {
                    open_close: Some(true),
                    change: Some(TextDocumentSyncKind::INCREMENTAL),
                    save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                    ..Default::default()
                }
                .into(),
            ),
            workspace: Some(WorkspaceServerCapabilities {
                workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                    supported: Some(true),
                    change_notifications: Some(OneOf::Left(true)),
                }),
                file_operations: Some(WorkspaceFileOperationsServerCapabilities {
                    will_rename: Some(FileOperationRegistrationOptions {
                        filters: vec![FileOperationFilter {
                            scheme: Some("file".into()),
                            pattern: FileOperationPattern {
                                glob: "**/*.kgr".into(),
                                matches: None,
                                options: None,
                            },
                        }],
                    }),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        },
        server_info: Some(ServerInfo {
            name: "kagari-analyzer".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        }),
    };
    let mut wire = to_value(result).expect("initialization capabilities serialize");
    // lsp-types 0.97 models the requests but omits this standard capability.
    wire["capabilities"]["typeHierarchyProvider"] = Value::Bool(true);
    wire
}
