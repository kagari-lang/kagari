//! Workspace root routing, off-loop discovery and single-writer graph commits.

mod echo;

use self::echo::Echoes;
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
use kagari_analyzer::workspace::{
    discovery::{
        CommittedProjectGraph, DeclarationScan, DiscoveredGraphDelta, DiscoveryError,
        OpenDocuments, discover_project,
    },
    physical::{possible_route, saved::SavedInputs},
    standalone::generated,
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    manifest::{LOCK_NAME, MANIFEST_NAME},
    modules::{ModuleDeclarations, ModuleLimits},
};
use kagari_source::{identity::FileId, source::SourceFile, source_database::normalize_source_name};
use lsp_server::{Request, RequestId, Response};
use lsp_types::{
    DidChangeWorkspaceFoldersParams, FileChangeType,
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
    notifications: BTreeMap<String, u64>,
}

pub(super) struct Root {
    pub(super) path: PathBuf,
    pub(super) rootless: bool,
    format: ProjectOptions,
    pub(super) graph: Option<Arc<CommittedProjectGraph>>,
    pub(super) state: DiscoveryState,
    watch: Option<DeclarationWatch>,
    cancel: CancellationToken,
    next_discovery: u64,
    capture_epoch: u64,
    failure: Option<Arc<DiscoveryError>>,
    scan: DeclarationScan,
    pending_overlays: BTreeMap<FileId, EditedOverlay>,
    // Save intent follows the open buffer; the comparison proof belongs to
    // just one capture and is discarded by begin().
    saved_paths: BTreeSet<String>,
    echoes: Echoes,
}

pub(super) struct DiscoveryReport {
    delta: DiscoveredGraphDelta,
    saved: Arc<SavedInputs>,
    confirmed: BTreeMap<String, u64>,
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
    input: OverlayInput,
    files: BTreeMap<FileId, EditedOverlay>,
    cancel: CancellationToken,
}

enum OverlayInput {
    Committed(Arc<CommittedProjectGraph>),
    Failed(Arc<DiscoveryError>),
}

pub(super) struct OverlayReport {
    reusable: bool,
    elapsed: Option<Duration>,
}

pub(super) enum DiscoveryState {
    Committed(u64),
    InFlight(u64),
    Failed(u64, String),
}

impl Root {
    fn failed_binding(&self) -> Option<&Arc<DiscoveryError>> {
        self.failure
            .as_ref()
            .filter(|error| error.is_binding_failure())
    }

    fn routes(&self, name: &str) -> bool {
        self.graph
            .as_ref()
            .is_some_and(|graph| graph.routes_path(name))
            || self
                .failed_binding()
                .is_some_and(|error| error.routes_source(name))
    }

    fn contains(&self, name: &str) -> bool {
        self.graph
            .as_ref()
            .is_some_and(|graph| graph.contains_path(name))
            || self
                .failed_binding()
                .is_some_and(|error| error.contains_source(name))
    }

    pub(super) fn cancel_discovery(&self) {
        self.cancel.cancel();
    }

    fn begin(&mut self, scan: DeclarationScan, disk_epoch: u64) -> u64 {
        self.echoes = Echoes::default();
        self.next_discovery += 1;
        let discovery = self.next_discovery;
        self.state = DiscoveryState::InFlight(discovery);
        self.capture_epoch = disk_epoch;
        self.scan = if self.rootless {
            DeclarationScan::Rootless
        } else {
            scan
        };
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
    // A dependency may not be known yet, even to another committed root.
    // Record intake independently of whether a notification routed anywhere.
    pub(super) fn note_path(&mut self, name: &str) {
        self.disk_epoch += 1;
        if self
            .entries
            .values()
            .any(|root| matches!(root.state, DiscoveryState::InFlight(_)))
        {
            self.notifications.insert(name.to_owned(), self.disk_epoch);
        }
    }

    pub(super) fn document_changed(&mut self, name: &str) {
        self.note_path(name);
        for root in self.entries.values_mut() {
            root.saved_paths.remove(name);
            root.echoes.provisional.remove(name);
        }
    }

    pub(super) fn prune_events(&mut self) {
        let oldest = self
            .entries
            .values()
            .filter(|root| matches!(root.state, DiscoveryState::InFlight(_)))
            .map(|root| root.capture_epoch)
            .min()
            .unwrap_or(self.disk_epoch);
        self.notifications.retain(|_, epoch| *epoch > oldest);
        self.disk_changes.retain(|_, epoch| *epoch > oldest);
    }

    pub(super) fn local(&self, name: &str) -> Option<u64> {
        self.folder(name)
            .or_else(|| self.manifest_declaration(name))
            .or_else(|| {
                let parent = Path::new(name).parent()?;
                self.entries
                    .iter()
                    .find_map(|(&id, root)| (root.rootless && root.path == parent).then_some(id))
            })
    }

    fn folder(&self, name: &str) -> Option<u64> {
        let path = Path::new(name);
        path.is_absolute()
            .then(|| {
                self.entries
                    .iter()
                    .filter(|(_, root)| !root.rootless && path.starts_with(&root.path))
                    .max_by_key(|(_, root)| root.path.components().count())
                    .map(|(&id, _)| id)
            })
            .flatten()
    }

    pub(super) fn relevant(&self, name: &str) -> BTreeSet<u64> {
        self.entries
            .iter()
            .filter(|(_, root)| root.routes(name))
            .map(|(&id, _)| id)
            .chain(self.local(name))
            .collect()
    }

    // Before first discovery a root has no routing index. A newly opened
    // external dependency must not publish a provisional loose analysis.
    pub(super) fn provisional_roots(&self, name: &str) -> impl Iterator<Item = u64> + '_ {
        let path = Path::new(name);
        let volume = path
            .is_absolute()
            .then(|| path.ancestors().last().expect("absolute path").to_owned());
        self.entries.iter().filter_map(move |(&id, root)| {
            (!root.rootless
                && root.graph.is_none()
                && matches!(root.state, DiscoveryState::InFlight(_))
                && volume
                    .as_ref()
                    .is_some_and(|volume| root.path.starts_with(volume)))
            .then_some(id)
        })
    }

    // An unresolved candidate gates admission. Once acquisition finishes,
    // only observed dependencies carry the result (including a failure).
    pub(super) fn dependencies(&self, name: &str) -> BTreeSet<u64> {
        self.entries
            .iter()
            .filter_map(|(&id, root)| {
                let pending = matches!(root.state, DiscoveryState::InFlight(_))
                    && root.pending_overlays.is_empty();
                (if pending {
                    root.routes(name)
                } else {
                    root.contains(name)
                })
                .then_some(id)
            })
            .chain(self.local(name))
            .collect()
    }

    // Manifest exports have provider scopes but no local package owners.
    fn manifest_declaration(&self, name: &str) -> Option<u64> {
        self.entries.iter().find_map(|(&id, root)| {
            let graph = root.graph.as_ref()?;
            graph.declaration_directory()?;
            graph.contains_declaration_path(name).then_some(id)
        })
    }

    pub(super) fn standalone_readonly(&self, name: &str) -> bool {
        generated(name) && self.manifest_declaration(name).is_none()
    }

    pub(super) fn awaiting_binding(&self, name: &str, local: Option<u64>) -> bool {
        // The loose root's own pending scan already gates its retained view.
        self.provisional_roots(name).any(|id| Some(id) != local)
            || self.dependencies(name).into_iter().any(|id| {
                let root = &self.entries[&id];
                Some(id) != local
                    && root.pending_overlays.is_empty()
                    && !matches!(root.state, DiscoveryState::Committed(_))
            })
    }

    fn exact_roots(&self, name: &str) -> BTreeSet<u64> {
        self.entries
            .iter()
            .filter_map(|(&id, root)| root.contains(name).then_some(id))
            .chain(self.local(name))
            .collect()
    }

    pub(super) fn format_options(&self, name: &str) -> Vec<ProjectOptions> {
        self.exact_roots(name)
            .into_iter()
            .filter(|id| !self.entries[id].rootless)
            .map(|id| self.entries[&id].format.clone())
            .collect()
    }

    pub(super) fn inspecting_overlay(&self, root: Option<u64>, file: FileId) -> bool {
        root.and_then(|id| self.entries.get(&id))
            .is_some_and(|root| root.pending_overlays.contains_key(&file))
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
        self.register_scope(path, false)
    }

    fn register_scope(&mut self, path: PathBuf, rootless: bool) -> Option<u64> {
        if self
            .roots
            .entries
            .values()
            .any(|root| root.rootless == rootless && root.path == path)
        {
            return None;
        }
        self.roots.next_id += 1;
        let id = self.roots.next_id;
        self.roots.entries.insert(
            id,
            Root {
                rootless,
                format: if rootless {
                    ProjectOptions::default()
                } else {
                    capture_project_options(&self.syntax, &path)
                },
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
                failure: None,
                scan: DeclarationScan::default(),
                pending_overlays: BTreeMap::new(),
                saved_paths: BTreeSet::new(),
                echoes: Echoes::default(),
            },
        );
        Some(id)
    }

    fn retire_scope(&mut self, id: u64) {
        if let Some(mut watch) = self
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

    // Unfoldered parents are discovery lifetimes only, never workspace folders
    // for package acquisition, tool options or external commands.
    pub(super) fn reconcile_unfoldered(&mut self, owner: Option<(u64, u64)>) -> Vec<u64> {
        self.text
            .reconcile_declarations(|name| self.roots.standalone_readonly(name));
        let mut parents: BTreeSet<_> = self
            .text
            .open_paths()
            .iter()
            .filter_map(|name| {
                let path = Path::new(name);
                if !path.is_absolute()
                    || self.roots.folder(name).is_some()
                    || self.roots.manifest_declaration(name).is_some()
                    || self.text.sources.file_id(name).is_some_and(|file| {
                        self.roots.entries.values().any(|root| {
                            !root.rootless
                                && root
                                    .graph
                                    .as_ref()
                                    .is_some_and(|graph| !graph.owners(file).is_empty())
                        })
                    })
                    || !path.extension().is_some_and(|ext| {
                        ext == "kgr" || (cfg!(windows) && ext.eq_ignore_ascii_case("kgr"))
                    })
                {
                    return None;
                }
                Some(path.parent()?.to_owned())
            })
            .collect();
        let mut retired = Vec::new();
        for (&id, root) in &self.roots.entries {
            if root.rootless && !parents.remove(&root.path) {
                retired.push((id, root.next_discovery));
            }
        }
        for (id, attempt) in retired {
            self.retire_scope(id);
            if let Some(owner) = owner {
                self.requests.resolve_parent(owner, id, attempt, false);
            }
        }
        parents
            .into_iter()
            .filter_map(|path| self.register_scope(path, true))
            .collect()
    }

    pub(super) fn change_folders(&mut self, params: DidChangeWorkspaceFoldersParams) {
        let mut refresh_lenses = false;
        for path in params
            .event
            .removed
            .iter()
            .filter_map(|folder| local_file_path(&folder.uri))
        {
            if let Some((&id, root)) = self
                .roots
                .entries
                .iter()
                .find(|(_, root)| !root.rootless && root.path == path)
            {
                refresh_lenses =
                    refresh_lenses || self.runnable_bindings_changed(root.graph.as_deref(), None);
                self.retire_scope(id);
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
        for id in self.reconcile_unfoldered(None) {
            self.begin_discovery(id, DeclarationScan::Rootless);
        }
        self.changed(Duration::ZERO);
        self.refresh_presentation(false, refresh_lenses);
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
        let mut saved = SavedInputs::for_paths(root.saved_paths.iter().cloned());
        let paths = self.text.open_paths();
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
            let mut target = None;
            let discover = || {
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook(&path, discovery)?;
                }
                let started = trace_enabled.then(Instant::now);
                let delta = discover_project(
                    &path,
                    OpenDocuments {
                        paths: &paths,
                        overlays: &overlays,
                    },
                    previous.as_deref(),
                    scan,
                    &mut saved,
                    |directory| {
                        if probe_watch {
                            target = WatchTarget::probe(&path, directory).map(Box::new);
                        }
                    },
                    &cancel,
                )?;
                if probe_watch && !delta.standalone_watches().is_empty() {
                    target =
                        WatchTarget::standalone(&path, delta.standalone_watches()).map(Box::new);
                }
                let elapsed = started.map(|started| started.elapsed());
                Ok(Box::new(DiscoveryReport {
                    delta,
                    saved: Arc::new(saved),
                    confirmed: BTreeMap::new(),
                    overlays,
                    elapsed,
                    edits,
                }))
            };
            let result = discover();
            #[cfg(test)]
            if let Some(hook) = discovered {
                hook(&path, discovery);
            }
            let _ = emit.send(Event::Discovered {
                root: id,
                discovery,
                target,
                result,
            });
        });
        if let Err(error) = submit {
            self.commit_discovery(id, discovery, None, Err(error.into()));
        }
    }

    pub(super) fn edit_overlay(&mut self, name: &str) -> bool {
        // The open was already resolved. A routing candidate that turned
        // out to be a distinct file is not an owner of this edit.
        self.roots.document_changed(name);
        let mut ids = self.roots.exact_roots(name);
        ids.retain(|id| {
            self.roots.entries[id]
                .failed_binding()
                .is_none_or(|failure| failure.declarations(name).is_some())
        });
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
            let input = if root.gated()
                || (matches!(root.state, DiscoveryState::InFlight(_))
                    && root.pending_overlays.is_empty())
            {
                None
            } else if let Some(failure) = root.failed_binding() {
                Some(OverlayInput::Failed(failure.clone()))
            } else if matches!(root.state, DiscoveryState::Failed(..)) {
                None
            } else {
                root.graph.clone().map(OverlayInput::Committed)
            };
            let saved = root.echoes.saved.take();
            let discovery = root.begin(DeclarationScan::AllowMissing, self.roots.disk_epoch);
            if let Some(input) = input {
                if !root.saved_paths.is_empty() {
                    root.echoes.saved = saved;
                }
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
                    input,
                    files: root.pending_overlays.clone(),
                    cancel: root.cancel.clone(),
                });
            } else {
                // The full snapshot includes edits from any interrupted inspection.
                root.pending_overlays.clear();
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
                        reusable: false,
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
        let edits = files.values().map(|file| file.trace).collect::<Vec<_>>();
        if let Some(elapsed) = report.elapsed {
            let status = if report.reusable {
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
        if !report.reusable || self.roots.entries[&id].gated() {
            self.roots
                .entries
                .get_mut(&id)
                .expect("registered root")
                .echoes
                .saved = None;
            self.submit_discovery(id, discovery, edits);
            return;
        }
        let root = self.roots.entries.get_mut(&id).expect("registered root");
        if let Some(failure) = root.failed_binding() {
            root.state = DiscoveryState::Failed(discovery, failure.message.clone());
            self.roots.prune_events();
            return;
        }
        root.state = DiscoveryState::Committed(discovery);
        self.roots.prune_events();
        self.update_edited_contexts(Some(id), files.keys().copied());
        self.prune_diagnostics();
    }

    fn retry_discovery(&mut self, id: u64, scan: DeclarationScan) {
        let previous = self.roots.entries[&id].next_discovery;
        let next = self.begin_discovery(id, scan);
        self.checks.retry_discovery(id, previous, next);
        self.roots.prune_events();
        self.next_generation();
    }

    pub(super) fn commit_discovery(
        &mut self,
        id: u64,
        discovery: u64,
        target: Option<Box<WatchTarget>>,
        result: Result<Box<DiscoveryReport>, DiscoveryError>,
    ) {
        let Some(root) = self.roots.entries.get_mut(&id) else {
            return;
        };
        if !matches!(root.state, DiscoveryState::InFlight(active) if active == discovery) {
            return;
        }
        // A save outside the folder can precede the first routing index.
        // Only a root that actually observed it needs a fresh disk capture.
        for name in mem::take(&mut root.echoes.provisional) {
            if match &result {
                Ok(report) => report.delta.observes(&name),
                Err(error) => error.routes_source(&name),
            } {
                root.saved_paths.insert(name);
            }
        }
        if root.gated() {
            if let Ok(report) = result {
                root.echoes.saved = Some(report.saved.clone());
                root.echoes.held = Some((target, report));
                self.inspect_echoes(id);
            } else {
                let scan = root.scan;
                self.begin_discovery(id, scan);
                self.changed(Duration::ZERO);
            }
            return;
        }
        let root = &self.roots.entries[&id];
        // Reacquire even for equal bytes: a replacement can invalidate the
        // entry proof, and close/reopen can preserve the source revision.
        if self.roots.notifications.iter().any(|(path, &epoch)| {
            epoch > root.capture_epoch
                && match &result {
                    Ok(report) => {
                        report.confirmed.get(path) != Some(&epoch) && report.delta.observes(path)
                    }
                    Err(error) => error.routes_source(path) || error.routes_manifest(path),
                }
        }) {
            return self.retry_discovery(id, root.scan);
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
                    .filter(|file| self.text.has_overlay(*file))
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
                    return self.retry_discovery(id, root.scan);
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
                    return self.retry_discovery(id, root.scan);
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
        // The exact destination is independent of whether this generation
        // can be used. Keep the previous watch on earlier manifest failures.
        if let Some(watch) = &mut root.watch
            && (target.is_some() || result.is_ok())
        {
            watch.update_target(target.map(|target| *target), &mut self.outgoing);
        }
        root.failure = None;
        if let Ok(report) = &result {
            // Detached inputs must not keep routing watcher events to this root.
            root.saved_paths.retain(|path| report.saved.observed(path));
            root.echoes.saved = (!root.saved_paths.is_empty()).then(|| report.saved.clone());
        }
        let folder = !root.rootless;
        let status = match result
            .and_then(|report| report.delta.commit(&mut self.text.sources, &root.cancel))
        {
            Ok(graph) => {
                if !changes.is_empty() || !changed_lookups.is_empty() {
                    self.roots.disk_epoch += 1;
                    for path in changes.iter().chain(changed_lookups.keys()) {
                        self.roots
                            .disk_changes
                            .insert(path.clone(), self.roots.disk_epoch);
                    }
                }
                let graph = Arc::new(graph);
                let previous = root.graph.replace(Arc::clone(&graph));
                root.state = DiscoveryState::Committed(discovery);
                if self.runnable_bindings_changed(previous.as_deref(), Some(&graph)) {
                    self.refresh_presentation(false, true);
                }
                "ok"
            }
            Err(error) => {
                changes.clear();
                changed_lookups.clear();
                eprintln!(
                    "kagari-analyzer: could not discover {}: {}",
                    root.path.display(),
                    error.message
                );
                root.state = DiscoveryState::Failed(discovery, error.message.clone());
                root.failure = Some(Arc::new(error));
                root.echoes = Echoes::default();
                "error"
            }
        };
        if let Some((elapsed, edits)) = trace_discovery {
            self.workspace_trace("workspaceDiscovery", id, elapsed, status, &edits, None);
        }
        if let Some(started) = started {
            self.record_phase("discoveryCommit", started.elapsed(), status);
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
        // Only a committed package binding proves ownership of an external
        // overlay. Revisit it after worker-side spelling and topology checks.
        if folder {
            for added in self.reconcile_unfoldered(Some((id, discovery))) {
                let attempt = self.begin_discovery(added, DeclarationScan::Rootless);
                self.requests
                    .resolve_parent((id, discovery), added, attempt, true);
            }
        }
        self.roots.prune_events();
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
                for root in self.roots.entries.values_mut().filter(|r| !r.rootless) {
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

    pub(super) fn watched_paths(&mut self, paths: &[(String, FileChangeType)]) {
        self.invalidate_external_edits(paths);
        let mut events = Vec::new();
        for (path, kind) in paths {
            let manifest = package_manifest(path);
            self.roots.note_path(manifest.as_deref().unwrap_or(path));
            events.push((path, *kind, manifest, self.roots.disk_epoch));
        }
        let style_roots: BTreeSet<_> = paths
            .iter()
            .map(|(path, _)| Path::new(path))
            .filter(|path| has_tool_options_name(path))
            .filter_map(Path::parent)
            .collect();
        if !style_roots.is_empty() {
            for root in self.roots.entries.values_mut() {
                if !root.rootless && style_roots.contains(root.path.as_path()) {
                    root.format = capture_project_options(&self.syntax, &root.path);
                }
            }
        }
        let mut check = false;
        let mut invalidate = Vec::new();
        let mut inspect = Vec::new();
        for (&id, root) in &mut self.roots.entries {
            let mut reload = false;
            let mut probe = false;
            for &(name, kind, ref manifest, epoch) in &events {
                let path = Path::new(name);
                if has_tool_options_name(path) {
                    continue;
                }
                if manifest
                    .as_deref()
                    .is_some_and(|path| package_check_input(root, path))
                {
                    check |= !root.rootless;
                    reload = true;
                    continue;
                }
                let extension = path.extension().and_then(|ext| ext.to_str());
                let source = extension.is_some_and(|ext| {
                    ext == "kgr" || (cfg!(windows) && ext.eq_ignore_ascii_case("kgr"))
                });
                let watch = root
                    .watch
                    .as_ref()
                    .is_some_and(|watch| watch.observes(path));
                let saved = source && root.may_echo(name);
                if !watch
                    && !saved
                    && !root.routes(name)
                    && !(!root.rootless
                        && path.starts_with(&root.path)
                        && (source || matches!(extension, Some("toml" | "lock"))))
                {
                    continue;
                }
                if saved
                    && !watch
                    && kind == FileChangeType::CHANGED
                    && !root
                        .graph
                        .as_ref()
                        .is_some_and(|graph| graph.contains_declaration_path(name))
                {
                    root.echoes.pending.insert(name.clone(), epoch);
                    probe = true;
                } else {
                    reload = true;
                }
            }
            if reload {
                invalidate.push(id);
            } else if probe {
                inspect.push(id);
            }
        }
        if !invalidate.is_empty() {
            for id in invalidate {
                self.begin_discovery(id, DeclarationScan::AllowMissing);
            }
            self.changed(Duration::ZERO);
        }
        for id in inspect {
            self.inspect_echoes(id);
        }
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
        let reusable = job.files.iter().all(|(&id, overlay)| {
            let file = &overlay.file;
            if job.cancel.check().is_err()
                || file.text().len() > ModuleLimits::default().max_file_bytes
            {
                return false;
            }
            let inspect = match &job.input {
                OverlayInput::Committed(graph) => graph.inspects_overlay(file),
                OverlayInput::Failed(_) => true,
            };
            let declarations = if inspect {
                let key = (id, file.revision());
                let entry = match parsed.entry(key) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let Ok(declarations) = ModuleDeclarations::inspect(file, &job.cancel)
                        else {
                            return false;
                        };
                        entry.insert(declarations)
                    }
                };
                Some(&*entry)
            } else {
                None
            };
            match &job.input {
                OverlayInput::Committed(graph) => graph.reuses_overlay(file, declarations),
                OverlayInput::Failed(failure) => failure.declarations(file.name()) == declarations,
            }
        });
        if job.cancel.check().is_ok() {
            let _ = emit.send(Event::OverlayInspected {
                root: job.root,
                discovery: job.discovery,
                report: OverlayReport {
                    reusable,
                    elapsed: started.map(|start| start.elapsed()),
                },
            });
        }
    }
}

fn package_manifest(name: &str) -> Option<String> {
    let path = Path::new(name);
    let filename = path.file_name().and_then(|name| name.to_str());
    if !filename.is_some_and(|file| {
        [MANIFEST_NAME, LOCK_NAME].iter().any(|expected| {
            file == *expected || (cfg!(windows) && file.eq_ignore_ascii_case(expected))
        })
    }) {
        return None;
    }
    normalize_source_name(path.with_file_name(MANIFEST_NAME).to_str()?).ok()
}

fn package_check_input(root: &Root, manifest: &str) -> bool {
    Path::new(manifest)
        .parent()
        .and_then(Path::to_str)
        .is_some_and(|parent| {
            root.path
                .to_str()
                .is_some_and(|path| possible_route(path, parent))
        })
        || root
            .graph
            .as_ref()
            .is_some_and(|graph| graph.routes_manifest(manifest))
        || root
            .failure
            .as_ref()
            .is_some_and(|error| error.routes_manifest(manifest))
}
