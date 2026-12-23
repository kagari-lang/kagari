//! Select a package view and preserve proven single-document replacements.

use super::{Documents, FIRST_DRAFT, SourceDatabaseError, SourceSnapshot, validate_module};
use crate::{
    identity::{FileId, Revision},
    package::PackageEnvironment,
    source::SourceFile,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

impl SourceSnapshot {
    /// Whether both snapshots retain the same physical documents and bindings.
    pub fn same_projection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.files, &other.files) && Arc::ptr_eq(&self.packages, &other.packages)
    }

    /// Compare successive projections from the same physical database.
    /// Return no update for identical inputs. A single text change with
    /// unchanged bindings and package scopes keeps the same edit lineage
    /// as a direct overlay replacement, even after a disk refresh.
    pub fn changed_projection(&self, next: Self) -> Option<Self> {
        if self.packages != next.packages || self.files.size() != next.files.size() {
            return Some(next);
        }
        if Arc::ptr_eq(&self.files, &next.files) {
            return None;
        }
        let mut changed = None;
        for (old, new) in self.files.values().zip(next.files.values()) {
            if old.id() != new.id() || old.module_identity() != new.module_identity() {
                return Some(next);
            }
            if old.revision() != new.revision() && changed.replace(new).is_some() {
                return Some(next);
            }
        }
        self.with_projected_edits(next.revision, [changed?])
    }

    /// Branch a captured physical document without changing its binding.
    /// Competing candidates can start at the same revision. Allocate distinct
    /// locations for them even if neither is ultimately published.
    pub fn replace_text(&self, id: FileId, text: String) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(FIRST_DRAFT);
        let old = self.file(id)?;
        if old.inline_range().is_some() || old.copied_sources().next().is_some() {
            return None;
        }
        let revision = Revision(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .ok()?,
        );
        let source = Arc::new(SourceFile::whole(
            old.name().to_owned(),
            text,
            old.module_identity().clone(),
            id,
            revision,
        ));
        self.with_projected_edits(revision, [&source])
    }

    /// Single edited member, if known. Reuse still requires a matching base
    /// checked by [Self::replaces_only].
    pub fn edited_file(&self) -> Option<FileId> {
        self.edit.as_ref().map(|(id, _)| *id)
    }

    /// Replace the text of edited members of this projection. The caller has
    /// established that membership and package scopes are still current.
    /// Returns `None` when none of the edits belong to this projection.
    /// Physical IDs identify the same source across revisions and projections.
    pub fn with_projected_edits<'a>(
        &self,
        revision: Revision,
        edited: impl IntoIterator<Item = &'a Arc<SourceFile>>,
    ) -> Option<Self> {
        let mut replacements = edited.into_iter().filter_map(|edited| {
            let old = self.file(edited.id())?;
            let bound = edited.project(old.module_identity().clone());
            Some((bound.id(), bound))
        });
        let first = replacements.next()?;
        let mut files = self.files.insert(first.0, first.1);
        let mut edit = Some((first.0, self.edit_base(first.0)));
        for (id, file) in replacements {
            edit = None;
            files.insert_mut(id, file);
        }
        Some(Self {
            revision,
            files: Arc::new(files),
            edit,
            packages: self.packages.clone(),
        })
    }

    // Coalesced edits of one member share a base. Its weak identity proves
    // equality of the rest of the projection without retaining old text.
    fn edit_base(&self, file: FileId) -> Weak<Documents> {
        match &self.edit {
            Some((id, base)) if *id == file => base.clone(),
            _ => Arc::downgrade(&self.files),
        }
    }

    /// Whether only this member was replaced, possibly several times.
    pub fn replaces_only(&self, previous: &Self, file: FileId) -> bool {
        let Some((id, base)) = &self.edit else {
            return false;
        };
        *id == file
            && Arc::ptr_eq(&self.packages, &previous.packages)
            && base.ptr_eq(&previous.edit_base(file))
    }

    /// Select and bind effective documents and attach the package environment for one context.
    /// Omitted documents do not participate. The projected snapshot keeps the physical
    /// revision; selected files keep their text, FileId and file revision. Module ownership
    /// must be unique within the view, but packages in the environment need not have documents.
    /// A repeated binding reuses the projected allocation while a consumer retains it.
    pub fn project_modules(
        &self,
        mut select: impl FnMut(&SourceFile) -> Option<ModuleIdentity>,
        packages: PackageEnvironment,
        cancel: &CancellationToken,
    ) -> Result<Self, SourceDatabaseError> {
        let mut files = Documents::default();
        let mut modules = BTreeSet::new();
        for file in self.files() {
            cancel
                .check()
                .map_err(|_| SourceDatabaseError::CaptureCancelled)?;
            let Some(module) = select(file) else { continue };
            validate_module(&module, file.name())?;
            if !modules.insert(module.clone()) {
                return Err(SourceDatabaseError::ModuleAlreadyBound { module });
            }
            let bound = file.project(module);
            files.insert_mut(bound.id(), bound);
        }
        cancel
            .check()
            .map_err(|_| SourceDatabaseError::CaptureCancelled)?;
        Ok(Self {
            revision: self.revision,
            files: Arc::new(files),
            edit: None,
            packages: Arc::new(packages),
        })
    }
}
