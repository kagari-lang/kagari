//! Initialization parameters and advertised LSP capabilities.

use crate::protocol::local_file_path;
use lsp_types::{
    CodeActionKind, CodeActionOptions, CodeActionProviderCapability, CompletionOptions,
    FileOperationFilter, FileOperationPattern, FileOperationRegistrationOptions,
    FoldingRangeProviderCapability, HoverProviderCapability, ImplementationProviderCapability,
    InitializeParams, InitializeResult, OneOf, PositionEncodingKind, RenameOptions,
    SelectionRangeProviderCapability, ServerCapabilities, ServerInfo, SignatureHelpOptions,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions,
    TypeDefinitionProviderCapability, WorkspaceFileOperationsServerCapabilities,
    WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    Uninitialized,
    AwaitingInitialized,
    Running,
    Shutdown,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ClientFeatures {
    pub(crate) completion_additional_edits: bool,
    pub(crate) code_action_edit: bool,
}

impl ClientFeatures {
    pub(crate) fn from_initialize(params: &InitializeParams) -> Self {
        let Some(text) = &params.capabilities.text_document else {
            return Self::default();
        };
        Self {
            completion_additional_edits: text
                .completion
                .as_ref()
                .and_then(|cap| cap.completion_item.as_ref())
                .and_then(|item| item.resolve_support.as_ref())
                .is_some_and(|resolve| {
                    resolve
                        .properties
                        .iter()
                        .any(|p| p == "additionalTextEdits")
                }),
            code_action_edit: text
                .code_action
                .as_ref()
                .and_then(|cap| cap.resolve_support.as_ref())
                .is_some_and(|resolve| resolve.properties.iter().any(|p| p == "edit")),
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

pub(crate) fn capabilities() -> InitializeResult {
    InitializeResult {
        capabilities: ServerCapabilities {
            position_encoding: Some(PositionEncodingKind::UTF16),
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
                    CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
                ]),
                resolve_provider: Some(true),
                ..Default::default()
            })),
            type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
            document_highlight_provider: Some(OneOf::Left(true)),
            hover_provider: Some(HoverProviderCapability::Simple(true)),
            completion_provider: Some(CompletionOptions {
                resolve_provider: Some(true),
                trigger_characters: Some(vec![".".into(), ":".into()]),
                ..Default::default()
            }),
            signature_help_provider: Some(SignatureHelpOptions {
                trigger_characters: Some(vec!["(".into(), ",".into()]),
                ..Default::default()
            }),
            document_symbol_provider: Some(OneOf::Left(true)),
            folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
            selection_range_provider: Some(SelectionRangeProviderCapability::Simple(true)),
            document_formatting_provider: Some(OneOf::Left(true)),
            document_range_formatting_provider: Some(OneOf::Left(true)),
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
    }
}
