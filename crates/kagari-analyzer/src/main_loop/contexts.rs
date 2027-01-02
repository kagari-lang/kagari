//! Select contexts and bind their exact inputs before submitting semantic builds.

use crate::{
    coordinator::{BuildJob, ContextOutcome},
    library,
    main_loop::{MainLoop, discovery::DiscoveryState},
    state::{ContextKey, ContextSlot, ContextVersion},
};
use kagari_analyzer::workspace::{ProjectionError, discovery::ProjectContext, include_builtins};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{identity::FileId, source::SourceFile, source_database::SourceSnapshot};
use lsp_server::Notification;
use lsp_types::{
    MessageType, ShowMessageParams,
    notification::{Notification as NotificationMethod, ShowMessage},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    sync::Arc,
    time::{Duration, Instant},
};

impl MainLoop<'_> {
    pub(super) fn changed(&mut self, debounce: Duration) {
        self.roots.prune_events();
        self.next_generation();
        self.restart_diagnostics(debounce, None);
        self.synchronize_contexts();
        self.prune_diagnostics();
    }

    pub(super) fn changed_overlay(&mut self, name: &str, file: FileId) {
        let pending_root = self.edit_overlay(name);
        self.roots.prune_events();
        self.next_generation();
        if pending_root {
            self.refresh_ready_views();
        } else {
            self.update_edited_contexts(None, [file]);
        }
    }

    pub(super) fn update_edited_contexts(
        &mut self,
        root: Option<u64>,
        files: impl IntoIterator<Item = FileId>,
    ) {
        let physical = &self.world.sources;
        let edited: Vec<_> = files
            .into_iter()
            .map(|id| physical.file(id).expect("accepted edits own live overlays"))
            .collect();
        let updated: Vec<_> = self
            .contexts
            .iter()
            .filter_map(|(key, slot)| {
                if key.root() != root {
                    return None;
                }
                // The retained projection already establishes membership, dependencies
                // and Host scopes, even while a semantic build is still in progress.
                let previous = slot.input.as_ref().ok()?;
                let started = self.trace.is_enabled().then(Instant::now);
                let source =
                    previous.with_projected_edits(physical.revision(), edited.iter().copied())?;
                self.trace_projection(started, "ok");
                Some((key.clone(), source))
            })
            .collect();
        for (key, source) in updated {
            let slot = self.contexts.get_mut(&key).expect("projected context");
            let files = mem::take(&mut slot.files);
            self.submit_context(key, files, Ok(source));
        }
        self.refresh_ready_views();
    }

    // A built-in can be shared by many projects. Its own imports are
    // provider-scoped. Reuse one projection with this exact file identity.
    pub(super) fn library_context(&self, id: FileId) -> Option<ContextKey> {
        self.contexts.iter().find_map(|(key, slot)| {
            slot.input.as_ref().ok()?.file(id)?;
            self.roots.committed(key.root()).then(|| key.clone())
        })
    }

    pub(super) fn retire_library_context(&mut self) {
        if self.text.libraries.is_empty()
            && self
                .contexts
                .get(&ContextKey::Rootless)
                .is_some_and(|slot| slot.files.is_empty())
        {
            self.contexts.remove(&ContextKey::Rootless);
            Arc::make_mut(&mut self.world)
                .ready
                .remove(&ContextKey::Rootless);
        }
    }

    pub(super) fn context_keys(&self, file: &SourceFile) -> Vec<ContextKey> {
        if library::reserved(file.name()) {
            return self.library_context(file.id()).into_iter().collect();
        }
        let owners: Vec<_> = self
            .roots
            .entries
            .iter()
            .filter_map(|(&root, entry)| Some((root, entry.graph.as_ref()?.owners(file.id()))))
            .flat_map(|(root, owners)| {
                owners
                    .iter()
                    .cloned()
                    .map(move |owner| ContextKey::Package(root, owner))
            })
            .collect();
        if !owners.is_empty() {
            return owners;
        }
        vec![self.loose_context(file.name())]
    }

    fn loose_context(&self, name: &str) -> ContextKey {
        self.roots
            .local(name)
            .or_else(|| {
                self.roots.entries.iter().find_map(|(&id, root)| {
                    root.graph
                        .as_ref()
                        .is_some_and(|graph| graph.contains_declaration_path(name))
                        .then_some(id)
                })
            })
            .map_or(ContextKey::Rootless, |id| {
                self.roots.entries[&id]
                    .graph
                    .as_ref()
                    .and_then(|graph| graph.standalone_selection(name))
                    .map_or(ContextKey::RootLoose(id), |key| {
                        ContextKey::Standalone(id, key.to_owned())
                    })
            })
    }

    pub(super) fn live_version(&self, key: &ContextKey) -> Option<ContextVersion> {
        self.roots
            .committed(key.root())
            .then(|| self.contexts.get(key).map(|slot| slot.version))
            .flatten()
    }

    pub(super) fn synchronize_contexts(&mut self) {
        let physical = self.world.sources.clone();
        let mut files_by_context = BTreeMap::<_, BTreeSet<_>>::new();
        for file in self.text.open.keys().filter_map(|id| physical.file(*id)) {
            for key in self.context_keys(file) {
                if !matches!(key, ContextKey::Package(..))
                    && self.roots.awaiting_binding(file.name(), key.root())
                {
                    continue;
                }
                files_by_context.entry(key).or_default().insert(file.id());
            }
        }
        // Allow navigation requests against closed, loaded package members, and reuse
        // untouched contexts after a neighboring package changes its input closure.
        for (&id, root) in &self.roots.entries {
            if let Some(graph) = &root.graph {
                for selection in graph.selections() {
                    files_by_context
                        .entry(ContextKey::Package(id, selection.clone()))
                        .or_default();
                }
            }
        }
        // If the caller closed first, the library tab can outlive its
        // workspace. A rootless view needs no physical source or overlay.
        if self.text.libraries.keys().any(|&id| {
            self.library_context(id)
                .is_none_or(|key| !files_by_context.contains_key(&key))
        }) {
            files_by_context.entry(ContextKey::Rootless).or_default();
        }
        self.contexts
            .retain(|key, _| files_by_context.contains_key(key));
        // A projection error can affect many contexts and may originate in
        // a closed document. Show it once while it blocks semantic requests.
        let mut reported = self
            .contexts
            .values()
            .filter_map(|slot| match &slot.input {
                Err(ProjectionError::StaleHost { message, .. }) => Some(message.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let cancel = CancellationToken::default();
        for (key, files) in files_by_context {
            let started = self.trace.is_enabled().then(Instant::now);
            let source = match &key {
                ContextKey::Rootless => physical
                    .project_modules(
                        |file| {
                            files
                                .contains(&file.id())
                                .then(|| file.module_identity().clone())
                        },
                        Default::default(),
                        &cancel,
                    )
                    .map_err(|error| error.to_string())
                    .and_then(|snapshot| include_builtins(snapshot, &cancel))
                    .map_err(ProjectionError::Input),
                ContextKey::RootLoose(id)
                | ContextKey::Standalone(id, _)
                | ContextKey::Package(id, _) => {
                    let root = &self.roots.entries[id];
                    if !matches!(root.state, DiscoveryState::Committed(_)) {
                        continue;
                    }
                    let Some(graph) = &root.graph else {
                        continue;
                    };
                    let project = match &key {
                        ContextKey::Package(_, selection) => ProjectContext::Package(selection),
                        _ => ProjectContext::Loose(&files),
                    };
                    graph.project_inputs(&physical, project, &cancel)
                }
            };
            self.trace_projection(started, if source.is_ok() { "ok" } else { "error" });
            if let Err(ProjectionError::StaleHost { message: error, .. }) = &source
                && reported.insert(error.clone())
            {
                self.outgoing.push(
                    Notification::new(
                        ShowMessage::METHOD.into(),
                        ShowMessageParams {
                            typ: MessageType::ERROR,
                            message: error.clone(),
                        },
                    )
                    .into(),
                );
            }
            self.update_context(key, files, source);
        }
        self.refresh_ready_views();
    }

    fn trace_projection(&self, started: Option<Instant>, status: &str) {
        if let Some(started) = started {
            self.record_phase("projectionAssembly", started.elapsed(), status);
        }
    }

    fn refresh_ready_views(&mut self) {
        // Restore a still-valid ready view after a root commits, but never expose
        // one from a currently pending or failed discovery.
        Arc::make_mut(&mut self.world).ready = self
            .contexts
            .iter()
            .filter_map(|(key, slot)| Some((key.clone(), self.ready_view(key, slot)?)))
            .collect();
    }

    pub(super) fn publish_context(&mut self, key: &ContextKey) {
        let ready = self
            .contexts
            .get(key)
            .and_then(|slot| self.ready_view(key, slot));
        let views = &mut Arc::make_mut(&mut self.world).ready;
        if let Some(ready) = ready {
            views.insert(key.clone(), ready);
        } else {
            views.remove(key);
        }
    }

    fn ready_view(
        &self,
        key: &ContextKey,
        slot: &ContextSlot,
    ) -> Option<(ContextVersion, Arc<ProjectView>)> {
        match &slot.outcome {
            Some(ContextOutcome::Ready(view)) if self.roots.committed(key.root()) => {
                Some((slot.version, view.clone()))
            }
            _ => None,
        }
    }

    fn update_context(
        &mut self,
        key: ContextKey,
        files: BTreeSet<FileId>,
        source: Result<SourceSnapshot, ProjectionError>,
    ) {
        let source = match source {
            Ok(new)
                if let Some(slot) = self.contexts.get_mut(&key)
                    && let Ok(old) = &slot.input =>
            {
                let Some(changed) = old.changed_projection(new) else {
                    slot.files = files;
                    return;
                };
                Ok(changed)
            }
            source => source,
        };
        self.submit_context(key, files, source);
    }

    fn submit_context(
        &mut self,
        key: ContextKey,
        files: BTreeSet<FileId>,
        input: Result<SourceSnapshot, ProjectionError>,
    ) {
        self.next_context += 1;
        let version = ContextVersion(self.next_context);
        let cancel = CancellationToken::default();
        // Dropping the old slot cancels its build. The replacement for the same
        // live context keeps the reusable database across source revisions.
        let cache = self
            .contexts
            .remove(&key)
            .map(|slot| slot.cache.clone())
            .unwrap_or_default();
        let outcome = match &input {
            Ok(source) => self
                .coordinator
                .submit(BuildJob {
                    submitted: self.trace.is_enabled().then(Instant::now),
                    generation: self.world.generation,
                    foreground: !files.is_empty(),
                    key: key.clone(),
                    version,
                    source: source.clone(),
                    cancel: cancel.clone(),
                    cache: cache.clone(),
                    #[cfg(test)]
                    before_build: self.hooks.build.clone(),
                })
                .err()
                .map(ContextOutcome::Failed),
            Err(error) => Some(ContextOutcome::Failed(error.to_string())),
        };
        self.contexts.insert(
            key,
            ContextSlot {
                version,
                input,
                files,
                outcome,
                cancel,
                cache,
            },
        );
    }
}
