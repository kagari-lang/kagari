//! Bind file operations on the acquisition lane before admitting semantic work.

use crate::{
    handlers::refactoring::{self, WorkspaceInputs},
    main_loop::{Event, MainLoop},
    protocol::local_file_path,
};
use kagari_analyzer::{
    ide::references::WorkspaceQueries,
    workspace::physical::{acquire_move, module_destinations, possible_route},
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::identity::FileId;
use lsp_server::{ErrorCode, RequestId, Response};
use lsp_types::RenameFilesParams;
use serde_json::Value;
use std::{collections::BTreeSet, path::PathBuf};

type Moves = Vec<(FileId, String)>;

pub(in crate::main_loop) struct FileMoves {
    pub(super) id: RequestId,
    pub(super) serial: u64,
    workspace: WorkspaceInputs,
    moves: Result<Option<Moves>, String>,
}

impl MainLoop<'_> {
    pub(super) fn acquire_file_moves(&mut self, id: RequestId, params: RenameFilesParams) {
        let local = |uri: &str| local_file_path(&uri.parse().ok()?);
        let Some(paths) = params
            .files
            .iter()
            .map(|file| Some((local(&file.old_uri)?, local(&file.new_uri)?)))
            .collect::<Option<Vec<_>>>()
        else {
            return self.respond(Response::new_ok(id, Value::Null));
        };
        let workspace = self.workspace_inputs(
            self.world
                .ready
                .values()
                .map(|(_, view)| view.clone())
                .collect(),
        );
        let active = self
            .requests
            .active
            .get_mut(&id)
            .expect("active file rename");
        active.external_paths = paths
            .iter()
            .filter_map(|(_, to)| module_destinations(to.to_str()?))
            .flatten()
            .collect();
        active.edit_generation = Some(self.world.generation);
        let serial = active.serial;
        let cancel = active.cancel.clone();
        let emit = self.emit.clone();
        let reply_id = id.clone();
        if let Err(error) = self.discovery.submit(move || {
            let moves = bind(&workspace, &paths, &cancel);
            let _ = emit.send(Event::FileMoves(Box::new(FileMoves {
                id: reply_id,
                serial,
                workspace,
                moves,
            })));
        }) {
            self.respond(Response::new_err(
                id,
                ErrorCode::RequestFailed as i32,
                error,
            ));
        }
    }

    pub(in crate::main_loop) fn admit_file_moves(&mut self, report: FileMoves) {
        let FileMoves {
            id,
            serial,
            workspace,
            moves,
        } = report;
        let Some(active) = self
            .requests
            .active
            .get(&id)
            .filter(|active| active.serial == serial)
        else {
            return;
        };
        if active.edit_generation != Some(self.world.generation) {
            self.respond(Response::new_err(
                id,
                ErrorCode::ContentModified as i32,
                "workspace changed during file acquisition".into(),
            ));
            return;
        }
        let moves = match moves {
            Ok(Some(moves)) => moves,
            Ok(None) => return self.respond(Response::new_ok(id, Value::Null)),
            Err(error) => {
                return self.respond(Response::new_err(
                    id,
                    ErrorCode::RequestFailed as i32,
                    error,
                ));
            }
        };
        if let Some(message) = self.unavailable_consumer(moves.iter().map(|(id, _)| *id)) {
            return self.respond(Response::new_err(
                id,
                ErrorCode::RequestFailed as i32,
                message,
            ));
        }
        let lexical = self.world.lexical_index.clone();
        let document_changes = self.client.document_changes;
        self.submit_workspace(id, true, move |cancel| {
            let result = refactoring::file_rename(
                &workspace,
                lexical.as_deref(),
                moves,
                document_changes,
                cancel,
            );
            (result, workspace.into_targets())
        });
    }
}

fn bind(
    workspace: &WorkspaceInputs,
    paths: &[(PathBuf, PathBuf)],
    cancel: &CancellationToken,
) -> Result<Option<Moves>, String> {
    let mut sources = BTreeSet::new();
    let mut destinations = Vec::<String>::new();
    let mut moves = Vec::new();
    for (old, new) in paths {
        cancel.check().map_err(|_| "file rename cancelled")?;
        let Some(name) = new.file_stem().and_then(|name| name.to_str()) else {
            return Ok(None);
        };
        let destination = new.to_str().ok_or("non-UTF-8 rename destination")?;
        let reserved =
            |stem: &str| stem == "mod" || (cfg!(windows) && stem.eq_ignore_ascii_case("mod"));
        if old.extension().is_none_or(|ext| ext != "kgr")
            || new.extension().is_none_or(|ext| ext != "kgr")
            || old
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_none_or(reserved)
            || reserved(name)
            || !WorkspaceQueries::valid_module_name(name)
            || destinations
                .iter()
                .any(|path| possible_route(path, destination))
        {
            return Ok(None);
        }
        let Some(id) = acquire_move(
            old,
            new,
            &workspace.physical,
            &workspace.graphs,
            workspace.open.keys().copied(),
            cancel,
        )?
        else {
            return Ok(None);
        };
        if !sources.insert(id) || !workspace.editable(id) {
            return Ok(None);
        }
        destinations.push(destination.into());
        moves.push((id, name.to_owned()));
    }
    Ok(Some(moves))
}
