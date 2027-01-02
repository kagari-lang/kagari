//! Live buffer metadata and the source database's sole writer.

use crate::{library, protocol::source_name};
use kagari_analyzer::workspace::standalone::generated;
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
use std::{cell::OnceCell, collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct OpenDocument {
    pub(crate) uri: Uri,
    pub(crate) version: i32,
    pub(crate) epoch: u64,
}

/// Library tabs participate in navigation and token lifetimes but never
/// become editable documents in the physical source database.
#[derive(Debug)]
pub(crate) enum Document<T> {
    Library(FileId),
    Editable(T),
}

pub(crate) struct TextState {
    pub(crate) sources: SourceDatabase,
    pub(crate) open: BTreeMap<FileId, OpenDocument>,
    pub(crate) libraries: BTreeMap<FileId, Arc<SourceFile>>,
    // A manifest can explicitly use the standalone path. Keep client bytes
    // outside the physical database until that ownership is established.
    withheld: BTreeMap<FileId, Arc<SourceFile>>,
    open_paths: OnceCell<Arc<[String]>>,
    next_epoch: u64,
}

impl TextState {
    pub(crate) fn new(sources: SourceDatabase) -> Self {
        Self {
            sources,
            open: BTreeMap::new(),
            libraries: BTreeMap::new(),
            withheld: BTreeMap::new(),
            open_paths: OnceCell::new(),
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
        let name = source_name(uri)?;
        if library::reserved(&name) {
            return Ok(library::source(&name));
        }
        Ok(self
            .sources
            .file_id(&name)
            .and_then(|id| snapshot.file(id).cloned()))
    }

    /// Share just the effective names across completion requests. A text edit
    /// changes no paths. Open and close retire this set even at equal revisions.
    pub(crate) fn open_paths(&self) -> Arc<[String]> {
        self.open_paths
            .get_or_init(|| {
                // A published declaration tab can outlive a missing disk base.
                self.open
                    .values()
                    .filter_map(|document| source_name(&document.uri).ok())
                    .collect()
            })
            .clone()
    }

    pub(crate) fn missing_declarations(&self) -> impl Iterator<Item = &str> {
        let snapshot = self.snapshot();
        self.withheld
            .iter()
            .filter(move |(id, _)| snapshot.file(**id).is_none())
            .map(|(_, draft)| draft.name())
    }

    pub(crate) fn reconcile_declarations(&mut self, readonly: impl Fn(&str) -> bool) {
        for name in self.open_paths().iter().filter(|name| generated(name)) {
            let id = self
                .sources
                .file_id(name)
                .expect("open declaration has an ID");
            if readonly(name) {
                if !self.withheld.contains_key(&id) {
                    let draft = self.snapshot().file(id).expect("editable overlay").clone();
                    self.sources
                        .close_overlay(name)
                        .expect("normalized open path");
                    self.withheld.insert(id, draft);
                }
            } else if let Some(draft) = self.withheld.remove(&id) {
                self.sources
                    .set(name, draft.text().to_owned(), SourceLayer::Overlay)
                    .expect("existing physical document");
            }
        }
    }

    pub(crate) fn has_overlay(&self, id: FileId) -> bool {
        self.open.contains_key(&id) && !self.withheld.contains_key(&id)
    }

    pub(crate) fn overlays(&self) -> BTreeMap<String, Arc<SourceFile>> {
        let source = self.snapshot();
        self.open
            .keys()
            .filter(|id| !self.withheld.contains_key(id))
            .filter_map(|&id| {
                let file = source.file(id)?;
                Some((file.name().to_owned(), file.clone()))
            })
            .collect()
    }

    pub(crate) fn open(
        &mut self,
        params: DidOpenTextDocumentParams,
    ) -> Result<Document<String>, String> {
        let item = params.text_document;
        let name = source_name(&item.uri)?;
        if library::reserved(&name) {
            let file = library::source(&name).ok_or("unknown library document")?;
            let id = file.id();
            self.libraries.insert(id, file);
            return Ok(Document::Library(id));
        }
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
        let id = if generated(&name) {
            let id = match self.sources.file_id(&name) {
                Some(id) => id,
                None => self
                    .sources
                    .apply_physical_bases(
                        BTreeMap::from([(name.clone(), None)]),
                        &Default::default(),
                    )
                    .map_err(|error| error.to_string())?[&name],
            };
            self.withheld
                .insert(id, Arc::new(SourceFile::new(&name, item.text)));
            id
        } else {
            self.sources
                .set(&name, item.text, SourceLayer::Overlay)
                .map_err(|error| error.to_string())?
        };
        self.next_epoch = self
            .next_epoch
            .checked_add(1)
            .expect("open document epoch exhausted");
        self.open_paths.take();
        self.open.insert(
            id,
            OpenDocument {
                uri: item.uri,
                version: item.version,
                epoch: self.next_epoch,
            },
        );
        Ok(Document::Editable(name))
    }

    pub(crate) fn change(
        &mut self,
        params: DidChangeTextDocumentParams,
    ) -> Result<Option<String>, String> {
        let name = source_name(&params.text_document.uri)?;
        if library::reserved(&name) {
            return Ok(None);
        }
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
            let source = self.sources.snapshot();
            let text = self
                .withheld
                .get(&id)
                .or_else(|| source.file(id))
                .expect("an open document has an overlay or withheld text")
                .apply_utf16_edits(params.content_changes.into_iter().map(utf16_edit))
                .map_err(|error| error.to_string())?;
            if let Some(draft) = self.withheld.get_mut(&id) {
                *draft = Arc::new(SourceFile::new(&name, text));
            } else {
                self.sources
                    .set(&name, text, SourceLayer::Overlay)
                    .map_err(|error| error.to_string())?;
            }
        }
        document.version = params.text_document.version;
        Ok((!self.withheld.contains_key(&id)).then_some(name))
    }

    pub(crate) fn close(
        &mut self,
        params: DidCloseTextDocumentParams,
    ) -> Result<Document<(String, FileId, Uri)>, String> {
        let name = source_name(&params.text_document.uri)?;
        if library::reserved(&name) {
            let file = library::source(&name).ok_or("unknown library document")?;
            self.libraries.remove(&file.id());
            return Ok(Document::Library(file.id()));
        }
        let id = self
            .sources
            .file_id(&name)
            .filter(|id| self.open.contains_key(id))
            .ok_or("document is not open")?;
        self.sources
            .close_overlay(&name)
            .map_err(|error| error.to_string())?;
        self.open_paths.take();
        self.withheld.remove(&id);
        let document = self.open.remove(&id).expect("open document");
        Ok(Document::Editable((name, id, document.uri)))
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
