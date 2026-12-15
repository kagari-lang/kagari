//! Select contexts and bind their exact inputs before submitting semantic builds.

use crate::{
    coordinator::{BuildJob, ContextOutcome},
    main_loop::{MainLoop, discovery::DiscoveryState},
    state::{ContextInput, ContextKey, ContextSlot, ContextVersion},
};
use kagari_analyzer::workspace::{ProjectionError, discovery::ProjectContext};
use kagari_base::cancellation::CancellationToken;
use kagari_core_source::include_foundation;
use kagari_sema::db::ProjectView;
use kagari_source::{identity::FileId, source::SourceFile, source_database::SourceSnapshot};
use lsp_server::Notification;
use lsp_types::{
    MessageType, ShowMessageParams,
    notification::{Notification as NotificationMethod, ShowMessage},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

impl MainLoop<'_> {
    pub(super) fn changed(&mut self, debounce: Duration) {
        self.next_generation();
        self.publication.restart(debounce);
        self.synchronize_contexts();
        self.prune_diagnostics();
    }

    pub(super) fn context_keys(&self, file: &SourceFile) -> Vec<ContextKey> {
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
            .map_or(ContextKey::Rootless, ContextKey::RootLoose)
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
                    .and_then(|snapshot| {
                        include_foundation(snapshot, &cancel).map_err(|error| error.to_string())
                    })
                    .map_err(ProjectionError::Input),
                ContextKey::RootLoose(id) | ContextKey::Package(id, _) => {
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
            if let Some(started) = started {
                let status = if source.is_ok() { "ok" } else { "error" };
                self.record_phase("projectionAssembly", started.elapsed(), status, None);
            }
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
        let input = source.as_ref().map(ContextInput::new).map_err(Clone::clone);
        if let Some(existing) = self.contexts.get_mut(&key)
            && input.is_ok()
            && input == existing.input
        {
            existing.files = files;
            return;
        }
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
        let outcome = match source {
            Ok(source) => self
                .coordinator
                .submit(BuildJob {
                    key: key.clone(),
                    version,
                    source,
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
