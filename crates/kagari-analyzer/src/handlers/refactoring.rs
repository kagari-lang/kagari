//! Convert verified physical references and rename edits to LSP coordinates.

use crate::{
    handlers::{RequestInput, SemanticRequest},
    language::{offset, range},
    library::{self, document_uri},
    state::text::OpenDocument,
};
use kagari_analyzer::{
    ide::references::WorkspaceQueries, lexical_index::LexicalIndex,
    workspace::discovery::CommittedProjectGraph,
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::{
    identity::{FileId, FileSpan, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use lsp_types::{
    DocumentChanges, Location, OneOf, OptionalVersionedTextDocumentIdentifier, Position,
    TextDocumentEdit, TextEdit, Uri, WorkspaceEdit,
};
use serde_json::{Value, to_value};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) struct WorkspaceInputs {
    pub(crate) views: Vec<Arc<ProjectView>>,
    pub(crate) physical: SourceSnapshot,
    /// Pin the same ownership and declaration roots used at admission.
    pub(crate) graphs: Vec<Arc<CommittedProjectGraph>>,
    pub(crate) open: BTreeMap<FileId, OpenDocument>,
    pub(crate) touched: RefCell<BTreeSet<FileId>>,
}

pub(crate) struct EditTarget {
    pub(crate) file: FileId,
    pub(crate) revision: Revision,
    pub(crate) open: Option<OpenDocument>,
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
    pub(crate) fn editable(&self, file: FileId) -> bool {
        self.physical
            .file(file)
            .is_some_and(|source| editable(source, self.graphs.iter().map(Arc::as_ref)))
    }

    pub(crate) fn uri(&self, file: &SourceFile) -> Option<Uri> {
        self.open
            .get(&file.id())
            .map(|doc| doc.uri.clone())
            .or_else(|| document_uri(file))
    }

    pub(crate) fn into_targets(mut self) -> Vec<EditTarget> {
        self.touched
            .into_inner()
            .into_iter()
            .map(|file| EditTarget {
                file,
                revision: self
                    .physical
                    .file(file)
                    .expect("checked physical edit")
                    .revision(),
                open: self.open.remove(&file),
            })
            .collect()
    }

    pub(crate) fn location(&self, site: FileSpan) -> Option<Location> {
        let file = self
            .physical
            .file(site.file)
            .map(Arc::as_ref)
            .or_else(|| self.views.iter().find_map(|view| view.source(site.file)))?;
        Some(Location::new(
            self.uri(file)?,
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
            if let Some(plan) = &plan {
                workspace
                    .touched
                    .borrow_mut()
                    .extend(plan.changes.iter().map(|site| site.file));
            }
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
                request.client.document_changes,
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
    moves: Vec<(FileId, String)>,
    document_changes: bool,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let search = WorkspaceQueries::new(&[], &workspace.views, &workspace.physical, lexical);
    let mut edits = Vec::new();
    for (id, name) in moves {
        cancel.check().map_err(|_| "file rename cancelled")?;
        workspace.touched.borrow_mut().insert(id);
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
        document_changes,
        edits.iter().map(|(site, name)| (*site, name.as_str())),
    )?)
    .map_err(|error| error.to_string())
}

fn workspace_edit<'a>(
    workspace: &WorkspaceInputs,
    document_changes: bool,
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
    let mut locations = Vec::new();
    let mut documents = Vec::new();
    for (id, edits) in by_file {
        let mut previous_end = 0;
        let file = workspace.physical.file(id).ok_or("missing rename source")?;
        let uri = workspace.uri(file).ok_or("missing rename URI")?;
        let mut replacements = Vec::with_capacity(edits.len());
        for (span, replacement) in edits.into_values() {
            if span.range.start < previous_end {
                return Err("rename edit ranges overlap".into());
            }
            let range = file
                .local_range(span)
                .and_then(|span| range(file, span))
                .ok_or("rename location is no longer available")?;
            replacements.push(TextEdit::new(range, replacement.into()));
            previous_end = span.range.end;
        }
        workspace.touched.borrow_mut().insert(id);
        if document_changes {
            documents.push(TextDocumentEdit {
                text_document: OptionalVersionedTextDocumentIdentifier {
                    uri,
                    version: workspace.open.get(&id).map(|document| document.version),
                },
                edits: replacements.into_iter().map(OneOf::Left).collect(),
            });
        } else {
            locations.push((uri, replacements));
        }
    }
    Ok(WorkspaceEdit {
        changes: (!document_changes).then(|| locations.into_iter().collect()),
        document_changes: document_changes.then_some(DocumentChanges::Edits(documents)),
        ..WorkspaceEdit::default()
    })
}
