//! Workspace root routing, off-loop discovery and single-writer graph commits.

use crate::{
    handlers::lifecycle::Lifecycle,
    main_loop::{Event, MainLoop},
    protocol::local_file_path,
    watch::{DeclarationWatch, WatchTarget},
};
use kagari_analyzer::workspace::discovery::{
    CommittedProjectGraph, DeclarationScan, DiscoveredGraphDelta, discover_project,
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::manifest::{LOCK_NAME, MANIFEST_NAME};
use kagari_source::{source::SourceFile, source_database::normalize_source_name};
use lsp_server::Response;
use lsp_types::DidChangeWorkspaceFoldersParams;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Roots {
    pub(super) entries: BTreeMap<u64, Root>,
    pub(super) watch_support: Option<bool>,
    retired_watches: Vec<DeclarationWatch>,
    next_id: u64,
    disk_epoch: u64,
    disk_changes: BTreeMap<String, u64>,
}

pub(super) struct Root {
    pub(super) path: PathBuf,
    pub(super) graph: Option<Arc<CommittedProjectGraph>>,
    pub(super) state: DiscoveryState,
    watch: Option<DeclarationWatch>,
    cancel: CancellationToken,
    next_discovery: u64,
    capture_epoch: u64,
    scan: DeclarationScan,
}

pub(super) struct DiscoveryReport {
    delta: DiscoveredGraphDelta,
    watch: Option<WatchTarget>,
    overlays: BTreeMap<String, Arc<SourceFile>>,
    elapsed: Option<Duration>,
}

pub(super) enum DiscoveryState {
    Committed(u64),
    InFlight(u64),
    Failed(u64, String),
}

impl Root {
    pub(super) fn cancel_discovery(&self) {
        self.cancel.cancel();
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Roots {
    pub(super) fn local(&self, name: &str) -> Option<u64> {
        let path = Path::new(name);
        path.is_absolute()
            .then(|| {
                self.entries
                    .iter()
                    .filter(|(_, root)| path.starts_with(&root.path))
                    .max_by_key(|(_, root)| root.path.components().count())
                    .map(|(&id, _)| id)
            })
            .flatten()
    }

    pub(super) fn relevant(&self, name: &str) -> BTreeSet<u64> {
        self.entries
            .iter()
            .filter(|(_, root)| {
                root.graph
                    .as_ref()
                    .is_some_and(|graph| graph.contains_path(name))
            })
            .map(|(&id, _)| id)
            .chain(self.local(name))
            .collect()
    }

    pub(super) fn committed(&self, root: Option<u64>) -> bool {
        root.is_none_or(|id| {
            self.entries
                .get(&id)
                .is_some_and(|root| matches!(root.state, DiscoveryState::Committed(_)))
        })
    }
}

impl MainLoop<'_> {
    pub(super) fn add_root(&mut self, path: PathBuf) -> Option<u64> {
        let path = PathBuf::from(normalize_source_name(path.to_str()?).ok()?);
        if self.roots.entries.values().any(|root| root.path == path) {
            return None;
        }
        self.roots.next_id += 1;
        let id = self.roots.next_id;
        self.roots.entries.insert(
            id,
            Root {
                path,
                graph: None,
                state: DiscoveryState::Committed(0),
                watch: self
                    .roots
                    .watch_support
                    .map(|relative| DeclarationWatch::new(id, relative)),
                cancel: CancellationToken::default(),
                next_discovery: 0,
                capture_epoch: 0,
                scan: DeclarationScan::default(),
            },
        );
        Some(id)
    }

    pub(super) fn change_folders(&mut self, params: DidChangeWorkspaceFoldersParams) {
        for path in params
            .event
            .removed
            .iter()
            .filter_map(|folder| local_file_path(&folder.uri))
        {
            let id = self
                .roots
                .entries
                .iter()
                .find_map(|(&id, root)| (root.path == path).then_some(id));
            if let Some(id) = id
                && let Some(mut watch) = self
                    .roots
                    .entries
                    .remove(&id)
                    .and_then(|mut root| root.watch.take())
            {
                watch.retire(&mut self.outgoing);
                if watch.has_pending_registration() {
                    self.roots.retired_watches.push(watch);
                }
            }
        }
        for path in params
            .event
            .added
            .iter()
            .filter_map(|folder| local_file_path(&folder.uri))
        {
            if let Some(id) = self.add_root(path) {
                self.begin_discovery(id, DeclarationScan::RequireConfigured);
            }
        }
        self.changed(Duration::ZERO);
    }

    pub(super) fn begin_discovery(&mut self, id: u64, scan: DeclarationScan) -> u64 {
        let root = self.roots.entries.get_mut(&id).expect("registered root");
        root.next_discovery += 1;
        let discovery = root.next_discovery;
        root.state = DiscoveryState::InFlight(discovery);
        root.capture_epoch = self.roots.disk_epoch;
        root.scan = scan;
        root.cancel.cancel();
        let cancel = CancellationToken::default();
        root.cancel = cancel.clone();
        let path = root.path.clone();
        let previous = root.graph.clone();
        let probe_watch = root.watch.is_some();
        let overlays = self.text.overlays();
        let emit = self.emit.clone();
        let trace_enabled = self.trace.is_enabled();
        #[cfg(test)]
        let hook = self.hooks.discover.clone();
        #[cfg(test)]
        let discovered = self.hooks.discovered.clone();
        let submit = self.discovery.submit(move || {
            if cancel.check().is_err() {
                return;
            }
            let discover = || {
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook(&path, discovery)?;
                }
                let started = trace_enabled.then(Instant::now);
                let delta = discover_project(&path, &overlays, previous.as_deref(), scan, &cancel)?;
                let elapsed = started.map(|started| started.elapsed());
                let target = if probe_watch {
                    delta
                        .declaration_directory()
                        .and_then(|directory| WatchTarget::probe(&path, directory))
                } else {
                    None
                };
                Ok(Box::new(DiscoveryReport {
                    delta,
                    watch: target,
                    overlays,
                    elapsed,
                }))
            };
            let result = discover();
            #[cfg(test)]
            if result.is_ok()
                && let Some(hook) = discovered
            {
                hook(&path, discovery);
            }
            let _ = emit.send(Event::Discovered {
                root: id,
                discovery,
                result,
            });
        });
        if let Err(error) = submit {
            self.commit_discovery(id, discovery, Err(error));
        }
        discovery
    }

    pub(super) fn commit_discovery(
        &mut self,
        id: u64,
        discovery: u64,
        result: Result<Box<DiscoveryReport>, String>,
    ) {
        let Some(root) = self.roots.entries.get(&id) else {
            return;
        };
        if !matches!(root.state, DiscoveryState::InFlight(active) if active == discovery) {
            return;
        }
        let mut changes = Vec::new();
        if let Ok(report) = &result {
            if let Some(elapsed) = report.elapsed {
                self.record_phase("workspaceDiscovery", elapsed, "ok", None);
            }
            let physical = self.text.snapshot();
            for (path, observed) in report.delta.observed_bases() {
                let live_overlay = self
                    .text
                    .sources
                    .file_id(path)
                    .filter(|file| self.text.open.contains_key(file))
                    .and_then(|file| physical.file(file))
                    .map(|file| file.revision());
                let captured_overlay = report.overlays.get(path).map(|file| file.revision());
                let base_changed = self.text.sources.physical_base(path) != observed;
                // A sibling can update this base without changing the effective overlay
                // revision. Retry the entire graph rather than mixing observations.
                if live_overlay != captured_overlay
                    || (base_changed
                        && self
                            .roots
                            .disk_changes
                            .get(path)
                            .is_some_and(|&epoch| epoch > root.capture_epoch))
                {
                    self.begin_discovery(id, root.scan);
                    self.next_generation();
                    return;
                }
                if base_changed {
                    changes.push(path.to_owned());
                }
            }
        }
        let started = self.trace.is_enabled().then(Instant::now);
        let root = self.roots.entries.get_mut(&id).expect("registered root");
        match result.and_then(|result| {
            let DiscoveryReport { delta, watch, .. } = *result;
            delta
                .commit(&mut self.text.sources, &root.cancel)
                .map(|graph| (graph, watch))
        }) {
            Ok((graph, target)) => {
                if !changes.is_empty() {
                    self.roots.disk_epoch += 1;
                    for path in changes {
                        self.roots.disk_changes.insert(path, self.roots.disk_epoch);
                    }
                }
                root.graph = Some(Arc::new(graph));
                root.state = DiscoveryState::Committed(discovery);
                if let Some(watch) = &mut root.watch {
                    watch.update_target(target, &mut self.outgoing);
                }
            }
            Err(error) => {
                eprintln!(
                    "kagari-analyzer: could not discover {}: {error}",
                    root.path.display()
                );
                root.state = DiscoveryState::Failed(discovery, error);
            }
        }
        if let Some(started) = started {
            let status = if matches!(root.state, DiscoveryState::Committed(_)) {
                "ok"
            } else {
                "error"
            };
            self.record_phase("discoveryCommit", started.elapsed(), status, None);
        }
        self.next_generation();
        self.synchronize_contexts();
        self.prune_diagnostics();
    }

    pub(super) fn watch_response(&mut self, response: Response) {
        if self.lifecycle != Lifecycle::Running {
            return;
        }
        for (&id, root) in &mut self.roots.entries {
            if let Some(watch) = &mut root.watch
                && watch.owns_response(&response.id)
            {
                if watch.acknowledge(response, &mut self.outgoing) {
                    self.begin_discovery(id, DeclarationScan::AllowMissing);
                    self.changed(Duration::ZERO);
                }
                return;
            }
        }
        if let Some(index) = self
            .roots
            .retired_watches
            .iter()
            .position(|watch| watch.owns_response(&response.id))
        {
            let mut watch = self.roots.retired_watches.swap_remove(index);
            watch.acknowledge(response, &mut self.outgoing);
        }
    }

    pub(super) fn watched_paths(&mut self, paths: &[String]) {
        let mut check = false;
        let ids: Vec<_> = self
            .roots
            .entries
            .iter()
            .filter(|(_, root)| {
                let package_input = paths.iter().any(|name| package_check_input(root, name));
                check |= package_input;
                package_input
                    || paths.iter().any(|name| {
                        let path = Path::new(name);
                        root.graph
                            .as_ref()
                            .is_some_and(|graph| graph.contains_path(name))
                            || root
                                .watch
                                .as_ref()
                                .is_some_and(|watch| watch.observes(path))
                            || (path.starts_with(&root.path)
                                && matches!(
                                    path.extension().and_then(|ext| ext.to_str()),
                                    Some("kgr" | "toml" | "lock")
                                ))
                    })
            })
            .map(|(&id, _)| id)
            .collect();
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.begin_discovery(id, DeclarationScan::AllowMissing);
        }
        self.changed(Duration::ZERO);
        if check {
            self.check_on_save();
        }
    }
}

fn package_check_input(root: &Root, name: &str) -> bool {
    let path = Path::new(name);
    let filename = path.file_name().and_then(|name| name.to_str());
    if !matches!(filename, Some(MANIFEST_NAME | LOCK_NAME)) {
        return false;
    }
    let manifest = path.with_file_name(MANIFEST_NAME);
    manifest.parent() == Some(root.path.as_path())
        || root.graph.as_ref().is_some_and(|graph| {
            manifest
                .to_str()
                .is_some_and(|path| graph.contains_manifest_path(path))
        })
}
