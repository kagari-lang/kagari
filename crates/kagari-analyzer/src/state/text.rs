//! Live buffer metadata and the source database's sole writer.

use crate::protocol::source_name;
use kagari_source::{
    identity::FileId,
    line_index::Position,
    source::{SourceFile, Utf16Edit},
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    Position as LspPosition, TextDocumentContentChangeEvent, Uri,
};
use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod tests;

pub(crate) struct OpenDocument {
    pub(crate) uri: Uri,
    pub(crate) version: i32,
    pub(crate) epoch: u64,
}

pub(crate) struct TextState {
    pub(crate) sources: SourceDatabase,
    pub(crate) open: BTreeMap<FileId, OpenDocument>,
    next_epoch: u64,
}

impl TextState {
    pub(crate) fn new(sources: SourceDatabase) -> Self {
        Self {
            sources,
            open: BTreeMap::new(),
            next_epoch: 0,
        }
    }

    pub(crate) fn snapshot(&self) -> SourceSnapshot {
        self.sources.snapshot()
    }

    pub(crate) fn file(
        &self,
        snapshot: &SourceSnapshot,
        uri: &Uri,
    ) -> Result<Option<Arc<SourceFile>>, String> {
        Ok(self
            .sources
            .file_id(&source_name(uri)?)
            .and_then(|id| snapshot.file(id).cloned()))
    }

    pub(crate) fn overlays(&self) -> BTreeMap<String, Arc<SourceFile>> {
        let source = self.snapshot();
        self.open
            .keys()
            .filter_map(|&id| {
                let file = source.file(id)?;
                Some((file.name().to_owned(), file.clone()))
            })
            .collect()
    }

    pub(crate) fn open(&mut self, params: DidOpenTextDocumentParams) -> Result<String, String> {
        let item = params.text_document;
        let name = source_name(&item.uri)?;
        if self
            .sources
            .file_id(&name)
            .is_some_and(|id| self.open.contains_key(&id))
        {
            return Err(format!("document already open: {name}"));
        }
        if item.language_id != "kagari" {
            return Err(format!(
                "unsupported document language: {}",
                item.language_id
            ));
        }
        let id = self
            .sources
            .set(&name, item.text, SourceLayer::Overlay)
            .map_err(|error| error.to_string())?;
        self.next_epoch = self
            .next_epoch
            .checked_add(1)
            .expect("open document epoch exhausted");
        self.open.insert(
            id,
            OpenDocument {
                uri: item.uri,
                version: item.version,
                epoch: self.next_epoch,
            },
        );
        Ok(name)
    }

    pub(crate) fn change(&mut self, params: DidChangeTextDocumentParams) -> Result<String, String> {
        let name = source_name(&params.text_document.uri)?;
        let id = self.sources.file_id(&name).ok_or("document is not open")?;
        let document = self.open.get_mut(&id).ok_or("document is not open")?;
        if params.text_document.version <= document.version {
            return Err(format!(
                "document version {} is not newer than {}",
                params.text_document.version, document.version
            ));
        }
        if params
            .content_changes
            .iter()
            .any(|change| change.range.is_none() && change.range_length.is_some())
        {
            return Err("a text edit specifying rangeLength requires a range".into());
        }
        if !params.content_changes.is_empty() {
            let text = self
                .sources
                .snapshot()
                .file(id)
                .expect("an open document has an overlay")
                .apply_utf16_edits(params.content_changes.into_iter().map(utf16_edit))
                .map_err(|error| error.to_string())?;
            self.sources
                .set(&name, text, SourceLayer::Overlay)
                .map_err(|error| error.to_string())?;
        }
        document.version = params.text_document.version;
        Ok(name)
    }

    pub(crate) fn close(
        &mut self,
        params: DidCloseTextDocumentParams,
    ) -> Result<(String, FileId, Uri), String> {
        let name = source_name(&params.text_document.uri)?;
        let id = self
            .sources
            .file_id(&name)
            .filter(|id| self.open.contains_key(id))
            .ok_or("document is not open")?;
        self.sources
            .close_overlay(&name)
            .map_err(|error| error.to_string())?;
        let document = self.open.remove(&id).expect("open document");
        Ok((name, id, document.uri))
    }
}

fn utf16_edit(change: TextDocumentContentChangeEvent) -> Utf16Edit {
    let position = |pos: LspPosition| Position {
        line: pos.line as usize,
        character: pos.character as usize,
    };
    match change.range {
        Some(range) => Utf16Edit::Range {
            range: position(range.start)..position(range.end),
            text: change.text,
        },
        None => Utf16Edit::Full(change.text),
    }
}
