use super::{
    CapturedSource, Document, SourceDatabase, SourceDatabaseError, SourceSnapshot, validate_module,
};
use crate::{identity::FileId, source::SourceFile};
use kagari_base::cancellation::CancellationToken;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl SourceDatabase {
    /// Current declaration-tree sources, including open overlays whose export base was removed.
    /// The files have the same effective text and identity as in the current snapshot.
    pub fn export_files(&self) -> impl Iterator<Item = &SourceFile> {
        self.documents
            .values()
            .filter(|doc| doc.export_base)
            .filter_map(|doc| self.snapshot.file(doc.id).map(Arc::as_ref))
    }

    /// Exported documents whose disk base is still present, using effective text.
    /// A retained overlay alone does not represent a published declaration.
    pub fn published_export_files(&self) -> impl Iterator<Item = &SourceFile> {
        self.documents
            .values()
            .filter(|doc| doc.export_base && doc.base.is_some())
            .filter_map(|doc| self.snapshot.file(doc.id).map(Arc::as_ref))
    }

    /// Reconciles one complete export with existing documents by normalized source name.
    /// Discovery supplies the base and module binding, never the editor overlay. Retired
    /// bases disappear unless an overlay still holds the document. Invalid or cancelled
    /// batches publish neither a partial module graph nor changed base layers.
    pub fn replace_generated(
        &mut self,
        sources: Vec<CapturedSource>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, SourceDatabaseError> {
        let check = || {
            cancel
                .check()
                .map_err(|_| SourceDatabaseError::CaptureCancelled)
        };
        check()?;
        let revision = self.next_revision();
        let mut updates = BTreeMap::new();
        let mut files = BTreeMap::new();
        let mut modules = BTreeSet::new();
        let mut changed = false;
        for source in sources {
            check()?;
            let name = self.source_name(&source.key)?;
            if source.display_name != source.key {
                let display = self.source_name(&source.display_name)?;
                if display != name {
                    return Err(SourceDatabaseError::GeneratedSourceNameMismatch { name, display });
                }
            }
            validate_module(&source.module, &name)?;
            if !modules.insert(source.module.clone()) {
                return Err(SourceDatabaseError::ModuleAlreadyBound {
                    module: source.module,
                });
            }
            let old = self.documents.get(&name);
            if updates.contains_key(&name)
                || old.is_some_and(|doc| self.source_name(&doc.display_name).as_ref() != Ok(&name))
            {
                return Err(SourceDatabaseError::GeneratedNameConflict { name });
            }
            let id = old.map_or_else(FileId::fresh, |doc| doc.id);
            let base: Arc<str> = source.text.into();
            let text = old.and_then(|doc| doc.overlay.as_ref()).unwrap_or(&base);
            let file = self.captured_file(id, revision, &name, &source.module, text);
            changed |= file.revision() == revision;
            files.insert(id, file);
            updates.insert(name, (id, source.module, base));
        }
        for (key, doc) in &self.documents {
            check()?;
            if updates.contains_key(key) || (doc.export_base && doc.overlay.is_none()) {
                continue;
            }
            // Captures may use a diagnostic path distinct from their addressable key.
            if let Ok(name) = self.source_name(&doc.display_name)
                && updates.contains_key(&name)
            {
                return Err(SourceDatabaseError::GeneratedNameConflict { name });
            }
            if !modules.insert(doc.module.clone()) {
                return Err(SourceDatabaseError::ModuleAlreadyBound {
                    module: doc.module.clone(),
                });
            }
            if let Some(file) = self.snapshot.file(doc.id) {
                files.insert(doc.id, file.clone());
            }
        }
        check()?;
        // Commit even if only a base hidden by an overlay has changed.
        self.documents.retain(|name, doc| {
            if doc.export_base && !updates.contains_key(name) {
                doc.base = None;
                return doc.overlay.is_some();
            }
            true
        });
        for (name, (id, module, base)) in updates {
            let overlay = self
                .documents
                .get_mut(&name)
                .and_then(|doc| doc.overlay.take());
            self.documents.insert(
                name.clone(),
                Document {
                    id,
                    module,
                    base: Some(base),
                    export_base: true,
                    overlay,
                    display_name: name,
                },
            );
        }
        if changed || files.len() != self.snapshot.files.size() {
            self.snapshot.files = Arc::new(files.into_iter().collect());
            self.snapshot.revision = revision;
        }
        Ok(self.snapshot())
    }
}
