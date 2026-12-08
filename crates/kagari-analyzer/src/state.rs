//! Main-loop ownership and exact versions for projected semantic inputs.

pub(crate) mod text;

use crate::coordinator::ContextOutcome;
use kagari_analyzer::lexical_index::LexicalIndex;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_package::identity::PackageSelection;
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::{FileId, Revision},
    package::PackageEnvironment,
    source_database::SourceSnapshot,
};
use serde::Deserialize;
use serde_json::{Value, from_value};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::Arc,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ContextKey {
    Rootless,
    RootLoose(u64),
    Package(u64, PackageSelection),
}

impl ContextKey {
    pub(crate) fn root(&self) -> Option<u64> {
        match self {
            Self::Rootless => None,
            Self::RootLoose(root) | Self::Package(root, _) => Some(*root),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ContextVersion(pub(crate) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RunId(pub(crate) u64);

/// Structural equality deliberately excludes the unrelated physical world revision.
#[derive(PartialEq, Eq)]
pub(crate) struct ContextInput {
    files: Vec<(FileId, Revision, ModuleIdentity)>,
    packages: PackageEnvironment,
}

impl ContextInput {
    pub(crate) fn new(source: &SourceSnapshot) -> Self {
        Self {
            files: source
                .files()
                .map(|file| (file.id(), file.revision(), file.module_identity().clone()))
                .collect(),
            packages: source.packages().clone(),
        }
    }
}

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
    pub(crate) input: Option<ContextInput>,
    pub(crate) files: BTreeSet<FileId>,
    pub(crate) outcome: Option<ContextOutcome>,
    pub(crate) cancel: CancellationToken,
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
}

impl ServerConfig {
    pub(crate) fn new(debounce_ms: u64, max_check_threads: usize) -> Self {
        Self {
            debounce: Duration::from_millis(debounce_ms),
            lint_enabled: true,
            check_on_save: CheckOnSaveMode::default(),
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
        if let Some(mode) = update.check_on_save {
            self.check_on_save = mode;
        }
        Ok(())
    }
}
