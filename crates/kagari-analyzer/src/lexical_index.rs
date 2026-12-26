//! Immutable syntax-only candidates for bounded workspace navigation.

mod summary;
#[cfg(test)]
mod tests;

use self::summary::FileSummary;
use crate::ide::symbols::SymbolKind;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// An authored outline site. It can be private or recovered; semantic consumers
/// must verify the declaration and its visibility in the consuming context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub file: FileId,
    pub revision: Revision,
    pub name: Arc<str>,
    pub kind: SymbolKind,
    /// Name selection in the physical source's bytes.
    pub span: Span,
    /// Enclosing declarations, outermost first, relative to the physical module.
    pub container: Arc<[Arc<str>]>,
}

/// Candidate postings and declaration outlines over exact physical source revisions.
/// Each successor retains unchanged file summaries and posting allocations.
#[derive(Debug, Clone, Default)]
pub struct LexicalIndex {
    files: BTreeMap<FileId, Arc<FileSummary>>,
    postings: BTreeMap<Arc<str>, Arc<BTreeSet<FileId>>>,
    aliases: BTreeMap<Arc<str>, Arc<BTreeMap<Arc<str>, usize>>>,
    contextual_aliases: BTreeMap<Arc<str>, usize>,
    glob_files: BTreeSet<FileId>,
    outlines: BTreeMap<Arc<str>, Arc<Vec<OutlineEntry>>>,
}

impl LexicalIndex {
    /// Build or update one immutable index. Parse only added and changed documents.
    /// Cancelled work leaves the previous index unchanged.
    pub fn update(
        previous: Option<&Self>,
        source: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let mut index = previous.cloned().unwrap_or_default();
        if let Some(previous) = previous {
            for &id in previous.files.keys() {
                cancel.check()?;
                if source.file(id).is_none() {
                    index.replace_file_postings(id, &[], cancel)?;
                }
            }
        }
        for source in source.files() {
            cancel.check()?;
            if index
                .files
                .get(&source.id())
                .is_some_and(|file| file.revision == source.revision())
            {
                continue;
            }
            let (file, outline) = FileSummary::prepare(source, cancel)?;
            index.insert(source.id(), file, outline, cancel)?;
        }
        cancel.check()?;
        Ok(index)
    }

    /// Whether all and only the supplied physical documents are represented
    /// at their exact revisions. Use the shared physical workspace across all
    /// consumer views so a stale alias cannot narrow a separate consumer.
    fn covers(
        &self,
        source: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        cancel.check()?;
        if source.files().len() != self.files.len() {
            return Ok(false);
        }
        for file in source.files() {
            cancel.check()?;
            if self
                .files
                .get(&file.id())
                .is_none_or(|indexed| indexed.revision != file.revision())
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Find documents spelling this name or any transitive import alias.
    /// `None` requires a conservative scan of all eligible consumers. A
    /// concrete set may overselect; resolve sites semantically before replying.
    /// Use unfiltered candidates for relations with implicit spellings.
    pub fn candidates(
        &self,
        name: &str,
        current: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<Option<BTreeSet<FileId>>, Cancelled> {
        Ok(self
            .candidate_sets([name], current, cancel)?
            .map(|[ids]| ids))
    }

    /// Keep independent alias closures under one physical revision check.
    pub(crate) fn candidate_sets<const N: usize>(
        &self,
        names: [&str; N],
        current: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<Option<[BTreeSet<FileId>; N]>, Cancelled> {
        if !self.covers(current, cancel)? {
            return Ok(None);
        }
        let mut sets = names.map(|_| BTreeSet::new());
        for (name, files) in names.into_iter().zip(&mut sets) {
            self.collect_candidates(name, files, cancel)?;
        }
        Ok(Some(sets))
    }

    fn collect_candidates(
        &self,
        name: &str,
        result: &mut BTreeSet<FileId>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut pending = vec![name];
        for alias in self.contextual_aliases.keys() {
            cancel.check()?;
            pending.push(alias.as_ref());
        }
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            cancel.check()?;
            if !seen.insert(name) {
                continue;
            }
            if let Some(aliases) = self.aliases.get(name) {
                for alias in aliases.keys() {
                    cancel.check()?;
                    pending.push(alias.as_ref());
                }
            }
            if let Some(files) = self.postings.get(name) {
                for &file in files.iter() {
                    cancel.check()?;
                    result.insert(file);
                }
            }
        }
        Ok(())
    }

    /// Enumerate outline entries spelling one exact name.
    pub fn named(&self, name: &str) -> impl Iterator<Item = &OutlineEntry> {
        self.outlines
            .get(name)
            .into_iter()
            .flat_map(|entries| entries.iter())
    }

    /// Group active declarations by spelling so fuzzy search scores each name once.
    pub fn declarations(&self) -> impl Iterator<Item = (&str, &[OutlineEntry])> {
        self.outlines
            .iter()
            .map(|(name, entries)| (name.as_ref(), entries.as_slice()))
    }

    /// Includes matching declarations, written aliases and files with a glob
    /// that could expose a spelling absent from their own tokens.
    pub(crate) fn matching_files(
        &self,
        exact: Option<&str>,
        mut matches: impl FnMut(&str) -> bool,
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<FileId>, Cancelled> {
        let mut matches_files = self.glob_files.clone();
        if let Some(name) = exact {
            for &file in self
                .postings
                .get(name)
                .into_iter()
                .flat_map(|files| files.iter())
            {
                cancel.check()?;
                matches_files.insert(file);
            }
        } else {
            for (name, files) in &self.postings {
                cancel.check()?;
                if !matches(name) {
                    continue;
                }
                for &file in files.iter() {
                    cancel.check()?;
                    matches_files.insert(file);
                }
            }
        }
        cancel.check()?;
        Ok(matches_files)
    }

    /// Whether this logical module's current authored text is indexed.
    pub(crate) fn covers_origin(&self, source: &SourceFile) -> bool {
        self.files
            .get(&source.origin_id())
            .is_some_and(|file| file.revision == source.revision())
    }

    fn insert(
        &mut self,
        id: FileId,
        mut file: FileSummary,
        outline: Vec<OutlineEntry>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.replace_file_postings(id, &file.identifiers, cancel)?;
        for (target, alias) in &file.aliases {
            cancel.check()?;
            let names = Arc::make_mut(self.aliases.entry(target.clone()).or_default());
            *names.entry(alias.clone()).or_default() += 1;
        }
        for alias in &file.contextual_aliases {
            cancel.check()?;
            *self.contextual_aliases.entry(alias.clone()).or_default() += 1;
        }
        for entry in outline {
            cancel.check()?;
            file.outline_names.insert(entry.name.clone());
            Arc::make_mut(self.outlines.entry(entry.name.clone()).or_default()).push(entry);
        }
        if file.has_glob {
            self.glob_files.insert(id);
        }
        self.files.insert(id, Arc::new(file));
        Ok(())
    }

    // Identifier postings contain only FileIds. Merge the sorted, unique
    // spellings once. Outlines carry source ranges and always need rebasing.
    fn update_postings(
        &mut self,
        id: FileId,
        mut old: &[Arc<str>],
        mut new: &[Arc<str>],
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        while !old.is_empty() || !new.is_empty() {
            cancel.check()?;
            match (old.first(), new.first()) {
                (Some(a), Some(b)) if a == b => {
                    old = &old[1..];
                    new = &new[1..];
                }
                (Some(name), next) if next.is_none_or(|b| name < b) => {
                    let members =
                        Arc::make_mut(self.postings.get_mut(name).expect("identifier posting"));
                    members.remove(&id);
                    if members.is_empty() {
                        self.postings.remove(name);
                    }
                    old = &old[1..];
                }
                _ => {
                    Arc::make_mut(self.postings.entry(new[0].clone()).or_default()).insert(id);
                    new = &new[1..];
                }
            }
        }
        Ok(())
    }

    // Only identifiers survive between revisions. Drop the previous summary
    // and its versioned contributions before installing any new ones.
    fn replace_file_postings(
        &mut self,
        id: FileId,
        next: &[Arc<str>],
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let Some(file) = self.files.remove(&id) else {
            return self.update_postings(id, &[], next, cancel);
        };
        self.glob_files.remove(&id);
        self.update_postings(id, &file.identifiers, next, cancel)?;
        for (target, alias) in &file.aliases {
            cancel.check()?;
            let names = Arc::make_mut(self.aliases.get_mut(target).expect("alias posting"));
            remove_owner(names, alias);
            if names.is_empty() {
                self.aliases.remove(target);
            }
        }
        for alias in &file.contextual_aliases {
            cancel.check()?;
            remove_owner(&mut self.contextual_aliases, alias);
        }
        for name in &file.outline_names {
            cancel.check()?;
            let entries = Arc::make_mut(self.outlines.get_mut(name).expect("outline posting"));
            entries.retain(|entry| entry.file != id);
            if entries.is_empty() {
                self.outlines.remove(name);
            }
        }
        Ok(())
    }
}

fn remove_owner(names: &mut BTreeMap<Arc<str>, usize>, name: &str) {
    let owners = names.get_mut(name).expect("alias contribution");
    *owners -= 1;
    if *owners == 0 {
        names.remove(name);
    }
}
