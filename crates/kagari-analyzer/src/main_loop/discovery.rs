//! Workspace root routing, off-loop discovery and single-writer graph commits.

use crate::{
    handlers::{
        formatting::{PROJECT_OPTIONS_FILE, ProjectOptions, capture_project_options},
        lifecycle::Lifecycle,
    },
    main_loop::{Event, MainLoop},
    protocol::local_file_path,
    transport::TraceEvent,
    watch::{DeclarationWatch, WatchTarget},
};
use crossbeam_channel::Sender;
use kagari_analyzer::workspace::discovery::{
    CommittedProjectGraph, DeclarationScan, DiscoveredGraphDelta, discover_project,
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    manifest::{LOCK_NAME, MANIFEST_NAME},
    modules::{ModuleDeclarations, ModuleLimits},
};
use kagari_source::{identity::FileId, source::SourceFile, source_database::normalize_source_name};
use lsp_server::{Request, RequestId, Response};
use lsp_types::{
    DidChangeWorkspaceFoldersParams,
    notification::{DidChangeWatchedFiles, Notification},
    request::{RegisterCapability, Request as RequestMethod},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    mem,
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
    format: ProjectOptions,
    pub(super) graph: Option<Arc<CommittedProjectGraph>>,
    pub(super) state: DiscoveryState,
    watch: Option<DeclarationWatch>,
    cancel: CancellationToken,
    next_discovery: u64,
    capture_epoch: u64,
    scan: DeclarationScan,
    pending_overlays: BTreeMap<FileId, EditedOverlay>,
    overlay_growth: BTreeMap<FileId, usize>,
    total_growth: usize,
}

pub(super) struct DiscoveryReport {
    delta: DiscoveredGraphDelta,
    watch: Option<WatchTarget>,
    overlays: BTreeMap<String, Arc<SourceFile>>,
    elapsed: Option<Duration>,
    edits: Vec<EditTrace>,
}

#[derive(Clone, Copy, serde::Serialize)]
struct EditTrace {
    document_version: i32,
    source_revision: u64,
}

#[derive(Clone)]
struct EditedOverlay {
    file: Arc<SourceFile>,
    trace: EditTrace,
}

struct OverlayJob {
    root: u64,
    discovery: u64,
    graph: Arc<CommittedProjectGraph>,
    files: BTreeMap<FileId, EditedOverlay>,
    cancel: CancellationToken,
}

pub(super) struct OverlayReport {
    growth: Option<BTreeMap<FileId, usize>>,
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

    fn begin(&mut self, scan: DeclarationScan, disk_epoch: u64) -> u64 {
        self.next_discovery += 1;
        let discovery = self.next_discovery;
        self.state = DiscoveryState::InFlight(discovery);
        self.capture_epoch = disk_epoch;
        self.scan = scan;
        self.cancel.cancel();
        self.cancel = CancellationToken::default();
        discovery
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

    pub(super) fn format_options(&self, name: &str) -> Vec<ProjectOptions> {
        self.relevant(name)
            .into_iter()
            .map(|id| self.entries[&id].format.clone())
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
                format: capture_project_options(&self.syntax, &path),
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
                pending_overlays: BTreeMap::new(),
                overlay_growth: BTreeMap::new(),
                total_growth: 0,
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
        root.pending_overlays.clear();
        let discovery = root.begin(scan, self.roots.disk_epoch);
        self.submit_discovery(id, discovery, Vec::new());
        discovery
    }

    fn submit_discovery(&mut self, id: u64, discovery: u64, edits: Vec<EditTrace>) {
        let root = &self.roots.entries[&id];
        let scan = root.scan;
        let cancel = root.cancel.clone();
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
                    edits,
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
    }

    pub(super) fn edit_overlay(&mut self, name: &str) -> bool {
        let ids = self.roots.relevant(name);
        if ids.is_empty() {
            return false;
        }
        let file_id = self.text.sources.file_id(name).expect("changed overlay");
        let file = self
            .text
            .snapshot()
            .file(file_id)
            .expect("open overlay")
            .clone();
        let trace = EditTrace {
            document_version: self.text.open[&file_id].version,
            source_revision: file.revision().0,
        };
        let mut jobs = Vec::new();
        for id in ids {
            let root = self.roots.entries.get_mut(&id).expect("registered root");
            let inspect = matches!(root.state, DiscoveryState::Committed(_))
                || !root.pending_overlays.is_empty();
            let discovery = root.begin(DeclarationScan::AllowMissing, self.roots.disk_epoch);
            if inspect && let Some(graph) = root.graph.clone() {
                root.pending_overlays.insert(
                    file_id,
                    EditedOverlay {
                        file: file.clone(),
                        trace,
                    },
                );
                jobs.push(OverlayJob {
                    root: id,
                    discovery,
                    graph,
                    files: root.pending_overlays.clone(),
                    cancel: root.cancel.clone(),
                });
            } else {
                self.submit_discovery(id, discovery, vec![trace]);
            }
        }
        if jobs.is_empty() {
            return true;
        }
        let emit = self.emit.clone();
        let trace_enabled = self.trace.is_enabled();
        let retries: Vec<_> = jobs.iter().map(|job| (job.root, job.discovery)).collect();
        if self
            .discovery
            .submit(move || inspect_overlays(jobs, trace_enabled, &emit))
            .is_err()
        {
            for (root, discovery) in retries {
                self.commit_overlay(
                    root,
                    discovery,
                    OverlayReport {
                        growth: None,
                        elapsed: None,
                    },
                );
            }
        }
        true
    }

    pub(super) fn commit_overlay(&mut self, id: u64, discovery: u64, report: OverlayReport) {
        let Some(root) = self.roots.entries.get_mut(&id) else {
            return;
        };
        if !matches!(root.state, DiscoveryState::InFlight(active) if active == discovery) {
            return;
        }
        let files = mem::take(&mut root.pending_overlays);
        let total = report.growth.as_ref().and_then(|growth| {
            // Subtract every displaced contribution before adding replacements.
            let unchanged = growth.keys().fold(root.total_growth, |bytes, file| {
                bytes - root.overlay_growth.get(file).copied().unwrap_or_default()
            });
            let total = growth
                .values()
                .try_fold(unchanged, |a, b| a.checked_add(*b))?;
            root.graph
                .as_ref()
                .expect("inspected a committed graph")
                .fits_overlay_growth(total)
                .then_some(total)
        });
        let edits = files.values().map(|file| file.trace).collect::<Vec<_>>();
        if let Some(elapsed) = report.elapsed {
            let status = if total.is_some() {
                "reused"
            } else {
                "discover"
            };
            self.workspace_trace(
                "workspaceOverlayInspection",
                id,
                elapsed,
                status,
                &edits,
                Some(0),
            );
        }
        let Some(total) = total else {
            self.submit_discovery(id, discovery, edits);
            return;
        };
        let root = self.roots.entries.get_mut(&id).expect("registered root");
        root.total_growth = total;
        for (file, bytes) in report.growth.expect("growth was checked") {
            if bytes == 0 {
                root.overlay_growth.remove(&file);
            } else {
                root.overlay_growth.insert(file, bytes);
            }
        }
        root.state = DiscoveryState::Committed(discovery);
        self.update_edited_contexts(Some(id), files.keys().copied());
        self.prune_diagnostics();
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
        let mut changes = BTreeSet::new();
        let mut changed_lookups = BTreeMap::new();
        let mut trace_discovery = None;
        if let Ok(report) = &result {
            if let Some(elapsed) = report.elapsed {
                trace_discovery = Some((elapsed, report.edits.clone()));
            }
            let physical = self.text.snapshot();
            let overlay_revision = |path| {
                self.text
                    .sources
                    .file_id(path)
                    .filter(|file| self.text.open.contains_key(file))
                    .and_then(|file| physical.file(file))
                    .map(|file| file.revision())
            };
            for (path, observed) in report.delta.observed_bases() {
                let live_overlay = overlay_revision(path);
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
                    changes.insert(path.to_owned());
                }
            }
            for (path, bytes) in report.delta.unbound_lookups() {
                let live_overlay = overlay_revision(path);
                if live_overlay != report.overlays.get(path).map(|file| file.revision())
                    || self
                        .roots
                        .disk_changes
                        .get(path)
                        .is_some_and(|&epoch| epoch > root.capture_epoch)
                {
                    self.begin_discovery(id, root.scan);
                    self.next_generation();
                    return;
                }
                if live_overlay.is_none()
                    && self.roots.entries.iter().any(|(&other, root)| {
                        other != id
                            && root
                                .graph
                                .as_ref()
                                .and_then(|graph| graph.lookup_bytes(path))
                                .is_some_and(|previous| previous != bytes)
                    })
                {
                    changed_lookups.insert(path.to_owned(), bytes);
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
                if !changes.is_empty() || !changed_lookups.is_empty() {
                    self.roots.disk_epoch += 1;
                    for path in changes.iter().chain(changed_lookups.keys()) {
                        self.roots
                            .disk_changes
                            .insert(path.clone(), self.roots.disk_epoch);
                    }
                }
                root.graph = Some(Arc::new(graph));
                root.state = DiscoveryState::Committed(discovery);
                root.overlay_growth.clear();
                root.total_growth = 0;
                if let Some(watch) = &mut root.watch {
                    watch.update_target(target, &mut self.outgoing);
                }
            }
            Err(error) => {
                changes.clear();
                changed_lookups.clear();
                eprintln!(
                    "kagari-analyzer: could not discover {}: {error}",
                    root.path.display()
                );
                root.state = DiscoveryState::Failed(discovery, error);
            }
        }
        let status = if matches!(root.state, DiscoveryState::Committed(_)) {
            "ok"
        } else {
            "error"
        };
        if let Some((elapsed, edits)) = trace_discovery {
            self.workspace_trace("workspaceDiscovery", id, elapsed, status, &edits, None);
        }
        if let Some(started) = started {
            self.record_phase("discoveryCommit", started.elapsed(), status, None);
        }
        let affected: Vec<_> = self
            .roots
            .entries
            .iter()
            .filter_map(|(&other, root)| {
                (other != id
                    && (matches!(root.state, DiscoveryState::Committed(_))
                        || !root.pending_overlays.is_empty())
                    && root.graph.as_ref().is_some_and(|graph| {
                        changes.iter().any(|path| graph.contains_path(path))
                            || changed_lookups.iter().any(|(path, bytes)| {
                                graph
                                    .lookup_bytes(path)
                                    .is_some_and(|previous| previous != *bytes)
                            })
                    }))
                .then_some(other)
            })
            .collect();
        for other in affected {
            self.begin_discovery(other, DeclarationScan::AllowMissing);
        }
        self.next_generation();
        self.synchronize_contexts();
        self.prune_diagnostics();
    }

    fn workspace_trace(
        &self,
        method: &str,
        root: u64,
        elapsed: Duration,
        status: &str,
        edits: &[EditTrace],
        disk_probes: Option<usize>,
    ) {
        #[derive(serde::Serialize)]
        struct WorkspaceTrace<'a> {
            #[serde(flatten)]
            event: TraceEvent<'a>,
            root: u64,
            edits: &'a [EditTrace],
            #[serde(skip_serializing_if = "Option::is_none")]
            disk_probes: Option<usize>,
        }
        self.record_trace(WorkspaceTrace {
            event: TraceEvent {
                method,
                generation: Some(self.world.generation),
                elapsed_ms: elapsed.as_secs_f64() * 1000.0,
                at_ms: self.trace.timestamp(Instant::now()),
                cache: None,
                status,
                source_cache: None,
                signature_reuse: None,
                document_version: None,
                run_id: None,
            },
            root,
            edits,
            disk_probes,
        });
    }

    pub(super) fn watch_response(&mut self, response: Response) {
        if self.lifecycle != Lifecycle::Running {
            return;
        }
        if response.id == RequestId::from(FORMAT_WATCH_ID.to_owned()) {
            if matches!(response.response_result, Ok(Value::Null)) {
                // Cover a change between the initial read and watcher activation.
                for root in self.roots.entries.values_mut() {
                    root.format = capture_project_options(&self.syntax, &root.path);
                }
            } else {
                eprintln!("kagari-analyzer: could not register tooling options watcher");
            }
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
        let style_roots: BTreeSet<_> = paths
            .iter()
            .map(Path::new)
            .filter(|path| has_tool_options_name(path))
            .filter_map(Path::parent)
            .collect();
        if !style_roots.is_empty() {
            for root in self.roots.entries.values_mut() {
                if style_roots.contains(root.path.as_path()) {
                    root.format = capture_project_options(&self.syntax, &root.path);
                }
            }
        }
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
                        if has_tool_options_name(path) {
                            return false;
                        }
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

    pub(super) fn register_format_watch(&mut self) {
        if self.roots.watch_support.is_some() {
            self.outgoing.push(Request::new(
                RequestId::from(FORMAT_WATCH_ID.to_owned()),
                RegisterCapability::METHOD.into(),
                json!({"registrations": [{
                    "id": FORMAT_WATCH_ID,
                    "method": DidChangeWatchedFiles::METHOD,
                    "registerOptions": {"watchers": [{"globPattern": format!("**/{PROJECT_OPTIONS_FILE}")}]}
                }]}),
            ).into());
        }
    }
}

const FORMAT_WATCH_ID: &str = "kagari-format-options-watch";

fn has_tool_options_name(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == PROJECT_OPTIONS_FILE)
}

fn inspect_overlays(jobs: Vec<OverlayJob>, trace: bool, emit: &Sender<Event>) {
    let mut parsed = BTreeMap::new();
    for job in jobs {
        let started = trace.then(Instant::now);
        let growth = job
            .files
            .iter()
            .map(|(&id, overlay)| {
                job.cancel.check().ok()?;
                let file = &overlay.file;
                let declarations = if job.graph.inspects_overlay(file) {
                    if file.text().len() > ModuleLimits::default().max_file_bytes {
                        return None;
                    }
                    let key = (id, file.revision());
                    let entry = match parsed.entry(key) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => {
                            entry.insert(ModuleDeclarations::inspect(file, &job.cancel).ok()?)
                        }
                    };
                    Some(&*entry)
                } else {
                    None
                };
                Some((id, job.graph.overlay_growth(file, declarations)?))
            })
            .collect();
        if job.cancel.check().is_ok() {
            let _ = emit.send(Event::OverlayInspected {
                root: job.root,
                discovery: job.discovery,
                report: OverlayReport {
                    growth,
                    elapsed: started.map(|start| start.elapsed()),
                },
            });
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
