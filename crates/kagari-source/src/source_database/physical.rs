use super::{Document, SourceDatabase, SourceDatabaseError, is_absolute_path};
use crate::{identity::FileId, source::SourceFile};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl SourceDatabase {
    /// Retained disk text, ignoring any editor overlay at the same physical key.
    pub fn physical_base(&self, name: &str) -> Option<&str> {
        let key = self.source_name(name).ok()?;
        self.documents.get(&key)?.base.as_deref()
    }

    /// Atomically install disk observations without changing any overlay or logical binding.
    /// `None` records disk absence while reserving the path's stable ID. Unmentioned paths
    /// are untouched. Returns the IDs of all mentioned paths, by normalized physical key.
    /// Only neutral documents (with their single-file identity) can be updated this way.
    pub fn apply_physical_bases(
        &mut self,
        bases: BTreeMap<String, Option<String>>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<String, FileId>, SourceDatabaseError> {
        let check = || {
            cancel
                .check()
                .map_err(|_| SourceDatabaseError::CaptureCancelled)
        };
        check()?;
        if bases.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut bound = BTreeSet::new();
        for document in self.documents.values() {
            check()?;
            bound.insert(&document.module);
        }
        let mut validated = BTreeMap::new();
        for (name, text) in bases {
            check()?;
            let name = self.source_name(&name)?;
            if !is_absolute_path(&name) {
                return Err(SourceDatabaseError::VirtualSourceRequiresHost);
            }
            let module = ModuleIdentity::single_file(&name);
            match self.documents.get(&name) {
                Some(doc)
                    if doc.module == module && !doc.export_base && doc.display_name == name => {}
                Some(_) => return Err(SourceDatabaseError::SourceModuleAlreadyBound),
                None if bound.contains(&module) => {
                    return Err(SourceDatabaseError::SourceModuleAlreadyBound);
                }
                None => {}
            }
            if validated.insert(name, (module, text)).is_some() {
                return Err(SourceDatabaseError::DuplicateCapturedSource);
            }
        }
        check()?;
        let revision = self.next_revision();
        let mut ids = BTreeMap::new();
        let mut changes = Vec::new();
        for (name, (module, base)) in validated {
            let doc = self
                .documents
                .entry(name.clone())
                .or_insert_with(|| Document {
                    id: FileId::fresh(),
                    display_name: name.clone(),
                    module,
                    base: None,
                    overlay: None,
                    export_base: false,
                });
            doc.base = base.map(Into::into);
            let id = doc.id;
            let text = doc.overlay.as_ref().or(doc.base.as_ref());
            if self.snapshot.file(id).map(|file| file.text()) != text.map(AsRef::as_ref) {
                let file = text.map(|text| {
                    Arc::new(SourceFile::whole(
                        name.clone(),
                        text.clone(),
                        doc.module.clone(),
                        id,
                        revision,
                    ))
                });
                changes.push((id, file));
            }
            ids.insert(name, id);
        }
        if !changes.is_empty() {
            let files = Arc::make_mut(&mut self.snapshot.files);
            for (id, file) in changes {
                if let Some(file) = file {
                    files.insert_mut(id, file);
                } else {
                    files.remove_mut(&id);
                }
            }
            self.snapshot.revision = revision;
        }
        Ok(ids)
    }
}
