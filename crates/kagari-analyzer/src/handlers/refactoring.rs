//! Convert verified physical references and rename edits to LSP coordinates.

use crate::{
    handlers::{RequestInput, SemanticRequest},
    language::{offset, range},
    library::{self, document_uri},
    protocol::local_file_path,
};
use kagari_analyzer::{
    ide::references::WorkspaceQueries, lexical_index::LexicalIndex,
    workspace::discovery::CommittedProjectGraph,
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use lsp_types::{Location, Position, RenameFilesParams, TextEdit, Uri, WorkspaceEdit};
use serde_json::{Value, to_value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) struct WorkspaceInputs {
    pub(crate) views: Vec<Arc<ProjectView>>,
    pub(crate) physical: SourceSnapshot,
    /// Pin the same ownership and declaration roots used at admission.
    pub(crate) graphs: Vec<Arc<CommittedProjectGraph>>,
    /// Client versions for open physical documents. A source revision can span several versions.
    pub(crate) versions: BTreeMap<FileId, i32>,
}

/// Single-document and workspace edits must agree on library and Host trees.
pub(crate) fn editable<'a>(
    source: &SourceFile,
    mut graphs: impl Iterator<Item = &'a CommittedProjectGraph>,
) -> bool {
    !library::reserved(source.name())
        && !graphs.any(|graph| {
            graph.owners(source.id()).is_empty() && graph.contains_declaration_path(source.name())
        })
}

impl WorkspaceInputs {
    pub(super) fn editable(&self, file: FileId) -> bool {
        self.physical
            .file(file)
            .is_some_and(|source| editable(source, self.graphs.iter().map(Arc::as_ref)))
    }

    pub(crate) fn location(&self, site: FileSpan) -> Option<Location> {
        let file = self
            .physical
            .file(site.file)
            .map(Arc::as_ref)
            .or_else(|| self.views.iter().find_map(|view| view.source(site.file)))?;
        Some(Location::new(
            document_uri(file)?,
            range(file, file.local_range(site)?)?,
        ))
    }
}

pub(crate) fn run(
    method: SemanticRequest,
    input: &SourceFile,
    request: &RequestInput<'_>,
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let Some(offset) = offset(input, position) else {
        return Ok(Value::Null);
    };
    let workspace = request
        .workspace
        .ok_or("workspace request has no admitted context")?;
    let search = WorkspaceQueries::new(
        request.views,
        &workspace.views,
        &workspace.physical,
        request.lexical,
    );
    let file = input.id();
    let result = match method {
        SemanticRequest::References(include_declaration) => {
            let sites = search
                .references(file, offset, include_declaration, cancel)
                .map_err(|e| e.to_string())?;
            to_value(
                sites
                    .into_iter()
                    .filter_map(|site| workspace.location(site))
                    .collect::<Vec<_>>(),
            )
        }
        SemanticRequest::Implementation => {
            let sites = search
                .implementations(file, offset, cancel)
                .map_err(|e| e.to_string())?;
            to_value(
                sites
                    .into_iter()
                    .filter_map(|site| workspace.location(site))
                    .collect::<Vec<_>>(),
            )
        }
        SemanticRequest::PrepareRename => {
            let plan = search
                .rename(file, offset, None, |file| workspace.editable(file), cancel)
                .map_err(|e| e.to_string())?;
            to_value(plan.and_then(|plan| range(input, plan.selected)))
        }
        SemanticRequest::Rename(name) => {
            let plan = search
                .rename(
                    file,
                    offset,
                    Some(&name),
                    |file| workspace.editable(file),
                    cancel,
                )
                .map_err(|e| e.to_string())?;
            let Some(plan) = plan else {
                return Err(
                    "rename would be ambiguous, invalid, or outside editable sources".into(),
                );
            };
            to_value(workspace_edit(
                workspace,
                plan.changes.into_iter().map(|site| (site, name.as_str())),
            )?)
        }
        _ => unreachable!("only workspace navigation reaches this handler"),
    };
    result.map_err(|e| e.to_string())
}

pub(crate) fn file_rename(
    workspace: &WorkspaceInputs,
    lexical: Option<&LexicalIndex>,
    params: RenameFilesParams,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let search = WorkspaceQueries::new(&[], &workspace.views, &workspace.physical, lexical);
    let mut edits = Vec::new();
    let mut sources = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    for file in params.files {
        cancel.check().map_err(|_| "file rename cancelled")?;
        let Some((id, name)) = renamed_module(workspace, &file.old_uri, &file.new_uri) else {
            return Ok(Value::Null);
        };
        if !sources.insert(id) || !destinations.insert(file.new_uri) {
            return Ok(Value::Null);
        }
        let plan = search
            .rename_module(id, &name, |file| workspace.editable(file), cancel)
            .map_err(|e| e.to_string())?;
        let Some(plan) = plan else {
            return Ok(Value::Null);
        };
        edits.extend(plan.changes.into_iter().map(|site| (site, name.clone())));
    }
    if edits.is_empty() {
        return Ok(Value::Null);
    }
    to_value(workspace_edit(
        workspace,
        edits.iter().map(|(site, name)| (*site, name.as_str())),
    )?)
    .map_err(|error| error.to_string())
}

fn renamed_module(workspace: &WorkspaceInputs, old: &str, new: &str) -> Option<(FileId, String)> {
    let old = local_file_path(&old.parse().ok()?)?;
    let new = local_file_path(&new.parse().ok()?)?;
    if old == new
        || old.parent()? != new.parent()?
        || old.extension()? != "kgr"
        || new.extension()? != "kgr"
        || old.file_stem()? == "mod"
    {
        return None;
    }
    let old = old.to_str()?;
    let name = new.file_stem()?.to_str()?;
    if name == "mod"
        || !WorkspaceQueries::valid_module_name(name)
        || new.try_exists().ok()?
        || workspace
            .physical
            .files()
            .any(|file| file.name() == new.to_str().unwrap_or_default())
    {
        return None;
    }
    let file = workspace.physical.files().find(|file| file.name() == old)?;
    if !workspace.editable(file.id()) {
        return None;
    }
    Some((file.id(), name.to_owned()))
}

fn workspace_edit<'a>(
    workspace: &WorkspaceInputs,
    changes: impl IntoIterator<Item = (FileSpan, &'a str)>,
) -> Result<WorkspaceEdit, String> {
    let mut by_file = BTreeMap::<FileId, BTreeMap<(usize, usize), (FileSpan, &str)>>::new();
    for (site, replacement) in changes {
        if let Some((_, previous)) = by_file
            .entry(site.file)
            .or_default()
            .insert((site.range.start, site.range.end), (site, replacement))
            && previous != replacement
        {
            return Err("rename requests assign different names to one token".into());
        }
    }
    let mut locations = Vec::<(Uri, Vec<TextEdit>)>::new();
    for edits in by_file.into_values() {
        let mut previous_end = 0;
        let mut uri = None;
        let mut replacements = Vec::with_capacity(edits.len());
        for (span, replacement) in edits.into_values() {
            if span.range.start < previous_end {
                return Err("rename edit ranges overlap".into());
            }
            let location = workspace
                .location(span)
                .ok_or("rename location is no longer available")?;
            uri = Some(location.uri);
            replacements.push(TextEdit::new(location.range, replacement.into()));
            previous_end = span.range.end;
        }
        if let Some(uri) = uri {
            locations.push((uri, replacements));
        }
    }
    Ok(WorkspaceEdit {
        changes: Some(locations.into_iter().collect()),
        ..WorkspaceEdit::default()
    })
}
