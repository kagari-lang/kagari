//! Main-loop ownership and exact versions for projected semantic inputs.

pub(crate) mod text;

use crate::coordinator::{ContextCache, ContextOutcome};
use kagari_analyzer::{lexical_index::LexicalIndex, workspace::ProjectionError};
use kagari_base::cancellation::CancellationToken;
use kagari_package::identity::PackageSelection;
use kagari_sema::db::ProjectView;
use kagari_source::{identity::FileId, source_database::SourceSnapshot};
use serde::Deserialize;
use serde_json::{Value, from_value};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ContextKey {
    Rootless,
    RootLoose(u64),
    Standalone(u64, PathBuf),
    Package(u64, PackageSelection),
}

impl ContextKey {
    pub(crate) fn root(&self) -> Option<u64> {
        match self {
            Self::Rootless => None,
            Self::RootLoose(root) | Self::Standalone(root, _) | Self::Package(root, _) => {
                Some(*root)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ContextVersion(pub(crate) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RunId(pub(crate) u64);

/// Immutable publication at one world generation. Interactive work retains only
/// its physical file and exact owning views, not the unrelated roots in this map.
#[derive(Clone, Default)]
pub(crate) struct WorldSnapshot {
    pub(crate) generation: u64,
    pub(crate) sources: SourceSnapshot,
    pub(crate) lexical_index: Option<Arc<LexicalIndex>>,
    pub(crate) ready: BTreeMap<ContextKey, (ContextVersion, Arc<ProjectView>)>,
}

pub(crate) struct ContextSlot {
    pub(crate) version: ContextVersion,
    pub(crate) input: Result<SourceSnapshot, ProjectionError>,
    pub(crate) files: BTreeSet<FileId>,
    pub(crate) outcome: Option<ContextOutcome>,
    pub(crate) cancel: CancellationToken,
    pub(crate) cache: ContextCache,
}

impl Drop for ContextSlot {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone)]
pub(crate) struct ServerConfig {
    pub(crate) debounce: Duration,
    pub(crate) lint_enabled: bool,
    pub(crate) max_check_threads: NonZeroUsize,
    pub(crate) check_on_save: CheckOnSaveMode,
    pub(crate) inlay_hints: InlayHintConfig,
    pub(crate) code_lens: CodeLensConfig,
    pub(crate) completion: CompletionConfig,
    pub(crate) format_width: Result<Option<usize>, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct InlayHintConfig {
    pub(crate) parameter_names: bool,
    pub(crate) binding_types: bool,
    pub(crate) closure_parameter_types: bool,
    pub(crate) chained_types: bool,
}

impl Default for InlayHintConfig {
    fn default() -> Self {
        Self {
            parameter_names: true,
            binding_types: true,
            closure_parameter_types: true,
            chained_types: true,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CodeLensConfig {
    pub(crate) references: bool,
    pub(crate) implementations: bool,
    pub(crate) runnables: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CompletionConfig {
    pub(crate) callable_snippets: CallableSnippets,
    pub(crate) postfix: PostfixConfig,
}

#[derive(Clone, Copy)]
pub(crate) struct PostfixConfig {
    pub(crate) enable: bool,
}

impl Default for PostfixConfig {
    fn default() -> Self {
        Self { enable: true }
    }
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CallableSnippets {
    #[default]
    AddParentheses,
    FillArguments,
    None,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub(crate) enum CheckOnSaveMode {
    #[default]
    InProcess,
    External {
        command: ExternalCheckCommand,
    },
    Off,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalCheckCommand {
    pub(crate) program: String,
    #[serde(default)]
    pub(crate) args: Vec<String>,
    /// Enables the frozen-input and input-receipt protocol.
    #[serde(default)]
    pub(crate) verified_input: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ConfigUpdate {
    debounce_ms: Option<u64>,
    lint_enabled: Option<bool>,
    max_check_threads: Option<NonZeroUsize>,
    check_on_save: Option<CheckOnSaveMode>,
    inlay_hints: HintUpdate,
    code_lens: LensUpdate,
    completion: CompletionUpdate,
    format: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct FormatUpdate {
    max_width: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct HintUpdate {
    parameter_names: Option<bool>,
    binding_types: Option<bool>,
    closure_parameter_types: Option<bool>,
    chained_types: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LensUpdate {
    references: Option<bool>,
    implementations: Option<bool>,
    runnables: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct CompletionUpdate {
    callable_snippets: Option<CallableSnippets>,
    postfix: Option<PostfixUpdate>,
}

#[derive(Deserialize)]
struct PostfixUpdate {
    enable: Option<bool>,
}

impl ServerConfig {
    pub(crate) fn new(debounce_ms: u64, max_check_threads: usize) -> Self {
        Self {
            debounce: Duration::from_millis(debounce_ms),
            lint_enabled: true,
            check_on_save: CheckOnSaveMode::default(),
            inlay_hints: InlayHintConfig::default(),
            code_lens: CodeLensConfig::default(),
            completion: CompletionConfig::default(),
            format_width: Ok(None),
            max_check_threads: NonZeroUsize::new(max_check_threads)
                .expect("validated thread count"),
        }
    }

    pub(crate) fn update(&mut self, settings: Value) -> Result<(), String> {
        let update: ConfigUpdate = from_value(settings.get("kagari").cloned().unwrap_or(settings))
            .map_err(|error| error.to_string())?;
        if let Some(CheckOnSaveMode::External { command }) = &update.check_on_save
            && command.program.trim().is_empty()
        {
            return Err("checkOnSave.command.program must not be empty".into());
        }
        self.debounce = update
            .debounce_ms
            .map_or(self.debounce, Duration::from_millis);
        self.max_check_threads = update.max_check_threads.unwrap_or(self.max_check_threads);
        self.lint_enabled = update.lint_enabled.unwrap_or(self.lint_enabled);
        let hints = update.inlay_hints;
        self.inlay_hints.parameter_names = hints
            .parameter_names
            .unwrap_or(self.inlay_hints.parameter_names);
        self.inlay_hints.binding_types = hints
            .binding_types
            .unwrap_or(self.inlay_hints.binding_types);
        self.inlay_hints.closure_parameter_types = hints
            .closure_parameter_types
            .unwrap_or(self.inlay_hints.closure_parameter_types);
        self.inlay_hints.chained_types = hints
            .chained_types
            .unwrap_or(self.inlay_hints.chained_types);
        let lens = update.code_lens;
        self.code_lens.references = lens.references.unwrap_or(self.code_lens.references);
        self.code_lens.implementations = lens
            .implementations
            .unwrap_or(self.code_lens.implementations);
        self.code_lens.runnables = lens.runnables.unwrap_or(self.code_lens.runnables);
        if let Some(style) = update.completion.callable_snippets {
            self.completion.callable_snippets = style;
        }
        if let Some(enable) = update.completion.postfix.and_then(|postfix| postfix.enable) {
            self.completion.postfix.enable = enable;
        }
        if let Some(format) = update.format {
            self.format_width = from_value::<FormatUpdate>(format)
                .map(|settings| settings.max_width)
                .map_err(|error| format!("invalid kagari.format settings: {error}"));
        }
        if let Some(mode) = update.check_on_save {
            self.check_on_save = mode;
        }
        Ok(())
    }
}
