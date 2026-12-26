//! Short-lived routes for edit targets with no workspace lookup.

use crate::{
    handlers::refactoring::EditTarget,
    main_loop::{Event, MainLoop},
};
use kagari_analyzer::workspace::physical::{check_loose_edits, possible_route};
use lsp_server::{ErrorCode, Response};
use lsp_types::FileChangeType;
use std::path::Path;

impl MainLoop<'_> {
    // A proposed destination or two loose buffers can be outside all
    // workspace folders. A watcher event still invalidates their proof.
    pub(in crate::main_loop) fn invalidate_external_edits(
        &mut self,
        changed: &[(String, FileChangeType)],
    ) {
        let affected: Vec<_> = self
            .requests
            .active
            .iter()
            .filter(|(_, active)| {
                active
                    .external_paths
                    .iter()
                    .any(|name| changed.iter().any(|(path, _)| possible_route(name, path)))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in affected {
            self.respond(Response::new_err(
                id,
                ErrorCode::ContentModified as i32,
                "external edit target changed".into(),
            ));
        }
    }

    pub(super) fn loose_edit_candidates(&self, targets: &[EditTarget]) -> Vec<String> {
        if self.text.open.len() < 2 {
            return Vec::new();
        }
        targets
            .iter()
            .filter_map(|target| {
                target.open.as_ref()?;
                let name = self.world.sources.file(target.file)?.name();
                if !Path::new(name).is_absolute()
                    || self.roots.entries.values().any(|root| {
                        root.graph
                            .as_ref()
                            .is_some_and(|graph| !graph.owners(target.file).is_empty())
                    })
                {
                    return None;
                }
                self.text
                    .open_paths()
                    .iter()
                    .any(|path| path != name && possible_route(name, path))
                    .then(|| name.to_owned())
            })
            .collect()
    }

    pub(super) fn check_loose_edits(
        &mut self,
        serial: u64,
        response: Response,
        targets: Vec<EditTarget>,
        paths: Vec<String>,
    ) {
        let id = response.id.clone();
        let active = self.requests.active.get_mut(&id).expect("active edit");
        active.external_paths.extend_from_slice(&paths);
        let cancel = active.cancel.clone();
        let overlays = self.text.overlays();
        let emit = self.emit.clone();
        if let Err(error) = self.discovery.submit(move || {
            let response = match check_loose_edits(&paths, &overlays, &cancel) {
                Ok(()) => response,
                Err(error) => {
                    Response::new_err(response.id, ErrorCode::RequestFailed as i32, error)
                }
            };
            let _ = emit.send(Event::LooseEditsChecked(serial, response, targets));
        }) {
            self.respond(Response::new_err(
                id,
                ErrorCode::RequestFailed as i32,
                error,
            ));
        }
    }
}
