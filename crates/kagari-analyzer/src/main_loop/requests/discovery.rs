//! Discovery attempts pinned by pending requests and publication gates.

use super::{Pending, Requests};
use crate::main_loop::{MainLoop, discovery::DiscoveryState};
use kagari_analyzer::workspace::ProjectionError;
use lsp_server::ErrorCode;
use std::collections::BTreeMap;

impl Requests {
    // A folder scan can bind or detach an external overlay. Only requests
    // waiting on that exact scan can follow its resulting discovery scopes.
    // Never retarget a dispatched request or replace a pinned attempt.
    pub(in crate::main_loop) fn resolve_parent(
        &mut self,
        owner: (u64, u64),
        parent: u64,
        attempt: u64,
        added: bool,
    ) {
        for request in self.active.values_mut() {
            let roots = match &mut request.pending {
                Some(Pending::Document(document)) if !added && document.contexts.is_empty() => {
                    let Some(roots) = &mut document.discovery else {
                        continue;
                    };
                    roots
                }
                Some(
                    Pending::WorkspaceSymbols(_, roots)
                    | Pending::FileRename(_, roots)
                    | Pending::Refresh(roots),
                ) => roots,
                _ => continue,
            };
            if roots.get(&owner.0) != Some(&owner.1) {
                continue;
            }
            if added {
                roots.entry(parent).or_insert(attempt);
            } else if roots.get(&parent) == Some(&attempt) {
                roots.remove(&parent);
            }
        }
    }
}

impl MainLoop<'_> {
    pub(super) fn discovery_id(&self, root: u64) -> u64 {
        match self.roots.entries[&root].state {
            DiscoveryState::Committed(id)
            | DiscoveryState::InFlight(id)
            | DiscoveryState::Failed(id, _) => id,
        }
    }

    pub(super) fn workspace_ready(
        &self,
        roots: &BTreeMap<u64, u64>,
    ) -> Result<bool, (ErrorCode, String)> {
        let ready = self.discoveries(roots)?;
        if ready {
            for (key, slot) in &self.contexts {
                if key.root().is_some_and(|id| roots.contains_key(&id))
                    && let Err(ProjectionError::StaleHost { message, .. }) = &slot.input
                {
                    return Err((ErrorCode::RequestFailed, message.clone()));
                }
            }
            // Without a physical source there is no projected context to inspect.
            // Use only the committed selection of this refresh, never client text.
            for name in self.text.missing_declarations() {
                if let Some(id) = self.roots.local(name)
                    && roots.contains_key(&id)
                    && let Some(graph) = &self.roots.entries[&id].graph
                    && let Some(message) = graph.standalone_failure(name)
                {
                    return Err((ErrorCode::RequestFailed, message));
                }
            }
        }
        Ok(ready)
    }

    pub(super) fn discoveries(
        &self,
        requirements: &BTreeMap<u64, u64>,
    ) -> Result<bool, (ErrorCode, String)> {
        let mut ready = true;
        for (&root, &id) in requirements {
            match self.roots.entries.get(&root).map(|root| &root.state) {
                Some(DiscoveryState::Committed(active)) if *active == id => {
                    ready &= !self.roots.entries[&root].gated();
                }
                Some(DiscoveryState::InFlight(active)) if *active == id => ready = false,
                Some(DiscoveryState::Failed(active, error)) if *active == id => {
                    return Err((ErrorCode::RequestFailed, error.clone()));
                }
                _ => {
                    return Err((
                        ErrorCode::ContentModified,
                        "workspace discovery was superseded".into(),
                    ));
                }
            }
        }
        Ok(ready)
    }
}
