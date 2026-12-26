//! A watcher suspicion is not a new discovery. Keep the original root and
//! run until a post-notification read either confirms or disproves the save.

use super::{DiscoveryReport, DiscoveryState, Root};
use crate::{
    main_loop::{Event, MainLoop},
    watch::WatchTarget,
};
use kagari_analyzer::workspace::{
    discovery::DeclarationScan,
    physical::{possible_route, saved::SavedInputs},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

#[derive(Default)]
pub(super) struct Echoes {
    pub(super) provisional: BTreeSet<String>,
    pub(super) saved: Option<Arc<SavedInputs>>,
    pub(super) pending: BTreeMap<String, u64>,
    pub(super) held: Option<(Option<Box<WatchTarget>>, Box<DiscoveryReport>)>,
    probing: bool,
}

impl Root {
    pub(in crate::main_loop) fn gated(&self) -> bool {
        !self.echoes.pending.is_empty()
    }

    pub(super) fn may_echo(&self, path: &str) -> bool {
        !matches!(self.state, DiscoveryState::Failed(..))
            && (self.saved_paths.contains(path)
                || (cfg!(windows)
                    && self
                        .saved_paths
                        .iter()
                        .any(|saved| possible_route(saved, path))))
    }
}

impl MainLoop<'_> {
    pub(in crate::main_loop) fn save_document(&mut self, name: &str) {
        self.roots.note_path(name);
        let open = self
            .text
            .sources
            .file_id(name)
            .is_some_and(|id| self.text.open.contains_key(&id));
        let known = self.roots.relevant(name);
        if open {
            let provisional: Vec<_> = self
                .roots
                .provisional_roots(name)
                .filter(|id| !known.contains(id))
                .collect();
            for id in provisional {
                self.roots
                    .entries
                    .get_mut(&id)
                    .expect("registered root")
                    .echoes
                    .provisional
                    .insert(name.to_owned());
            }
        }
        for id in known {
            if open {
                self.roots
                    .entries
                    .get_mut(&id)
                    .expect("registered root")
                    .saved_paths
                    .insert(name.to_owned());
            }
            self.begin_discovery(id, DeclarationScan::AllowMissing);
        }
        self.changed(Duration::ZERO);
    }

    pub(super) fn inspect_echoes(&mut self, id: u64) {
        let root = self.roots.entries.get_mut(&id).expect("registered root");
        if root.echoes.probing || !root.gated() || !root.pending_overlays.is_empty() {
            return;
        }
        let Some(saved) = root.echoes.saved.clone() else {
            // The save's read (not the old database base) is the comparison input.
            return;
        };
        root.echoes.probing = true;
        let discovery = root.next_discovery;
        let paths = root.echoes.pending.clone();
        let cancel = root.cancel.clone();
        let overlays = self.text.overlays();
        let emit = self.emit.clone();
        #[cfg(test)]
        let inspected = self.hooks.inspected.clone();
        #[cfg(test)]
        let path = root.path.clone();
        if self
            .discovery
            .submit(move || {
                let equal = saved.unchanged(paths.keys(), &overlays, &cancel);
                #[cfg(test)]
                if let Some(hook) = inspected {
                    hook(&path, discovery);
                }
                let _ = emit.send(Event::EchoInspected {
                    root: id,
                    discovery,
                    paths,
                    equal,
                });
            })
            .is_err()
        {
            self.invalidate_echo(id);
        }
    }

    pub(in crate::main_loop) fn finish_echoes(
        &mut self,
        id: u64,
        discovery: u64,
        paths: BTreeMap<String, u64>,
        equal: bool,
    ) {
        let Some(root) = self.roots.entries.get_mut(&id) else {
            return;
        };
        if root.next_discovery != discovery || !root.echoes.probing {
            return;
        }
        if !equal {
            return self.invalidate_echo(id);
        }
        root.echoes.probing = false;
        for (path, epoch) in paths {
            if root.echoes.pending.get(&path) == Some(&epoch) {
                root.echoes.pending.remove(&path);
                if let Some((_, report)) = &mut root.echoes.held {
                    report.confirmed.insert(path, epoch);
                }
            }
        }
        if root.gated() {
            self.inspect_echoes(id);
        } else if let Some((target, report)) = root.echoes.held.take() {
            self.commit_discovery(id, discovery, target, Ok(report));
        } else {
            debug_assert!(matches!(root.state, DiscoveryState::Committed(_)));
            self.flush_deferred_diagnostics();
        }
    }

    fn invalidate_echo(&mut self, id: u64) {
        self.begin_discovery(id, DeclarationScan::AllowMissing);
        self.changed(Duration::ZERO);
    }
}
