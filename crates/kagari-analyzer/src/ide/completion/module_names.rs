//! Derive a module declaration's lookup directory without observing the disk.

use super::{CompletionCandidate, CompletionKind, CompletionSite, ModuleSlot};
use crate::{
    ide::imports::ImportMatcher,
    workspace::module_files::{self, ModuleFiles},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use kagari_hir::imports::BindingOrigin;
use kagari_sema::db::{ModuleView, ProjectView};
use kagari_syntax::token::TokenKind;
use kagari_types::names::NameNamespace;
use std::{collections::BTreeSet, path::Path};

impl ModuleSlot {
    pub(super) fn at(
        view: &ProjectView,
        module: ModuleView<'_>,
        site: &CompletionSite<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        // A contextual modifier such as 'value' can be consumed as this
        // declaration's missing name just before the next struct.
        if matches!(site.following, Some(TokenKind::LBrace | TokenKind::Ident))
            || site.following == Some(TokenKind::StructKw)
                && site.prefix.is_empty()
                && site.replacement.start != site.replacement.end
        {
            return Ok(None);
        }
        let root = ModuleIdentity::root(module.identity().package().clone());
        let Some(file) = view.module_by_identity(&root) else {
            return Ok(None);
        };
        let Some(root) = Path::new(file.source().name())
            .parent()
            .filter(|path| path.is_absolute())
        else {
            return Ok(None);
        };
        let names = &module.names().items;
        let mut editing = None;
        let mut declared = BTreeSet::new();
        let mut external = BTreeSet::new();
        for name in names.spellings() {
            cancel.check()?;
            let Some(entry) = names.entry(name, NameNamespace::Type) else {
                continue;
            };
            for binding in &entry.strong {
                cancel.check()?;
                if let BindingOrigin::ModuleDeclaration { module: id, .. } = binding.origin {
                    if binding.location.is_some_and(|loc| {
                        loc.range.start <= site.replacement.start
                            && site.replacement.end <= loc.range.end
                    }) {
                        editing = module
                            .identity()
                            .child(name)
                            .ok()
                            .and_then(|identity| view.module_by_identity(&identity))
                            .map(|child| child.source().name().to_owned());
                        continue;
                    }
                    if !module.lowered().module.headers.modules[id.index()].inline {
                        external.insert(module_files::key(name));
                        continue;
                    }
                }
                declared.insert(name.to_owned());
            }
        }
        let parent = module.identity().segments().collect::<Vec<_>>().join("/");
        Ok(Some(Self {
            root: root.into(),
            parent,
            editing,
            declared,
            external,
            semicolon: site.following != Some(TokenKind::Semi),
        }))
    }

    /// Require the same lookup and edit. A conflict in any owner excludes the name.
    pub fn agree(&mut self, other: Self) -> bool {
        if self.root != other.root
            || self.parent != other.parent
            || self.semicolon != other.semicolon
        {
            return false;
        }
        if self.editing != other.editing {
            self.editing = None;
        }
        self.declared.extend(other.declared);
        self.external.extend(other.external);
        true
    }

    /// On a workspace worker, list names for an agreed package declaration.
    /// Reads directory entries and file metadata only. Unavailable directories
    /// yield no disk suggestions. The package loader still resolves the edit.
    pub fn discover(
        &self,
        sources: &ModuleFiles,
        prefix: &str,
        cancel: &CancellationToken,
    ) -> Result<impl ExactSizeIterator<Item = CompletionCandidate>, Cancelled> {
        let files = sources.children(&self.root, &self.parent, self.editing.as_deref(), cancel)?;
        let matcher = ImportMatcher::completion(prefix);
        let mut candidates = Vec::new();
        for (name, path) in files {
            cancel.check()?;
            let Some(rank) = matcher.rank(&name) else {
                continue;
            };
            if self.declared.contains(&name) || self.external.contains(&module_files::key(&name)) {
                continue;
            }
            candidates.push((rank, name, path));
        }
        candidates.sort_unstable();
        cancel.check()?;
        Ok(candidates.into_iter().map(|(_, name, path)| {
            let mut item = CompletionCandidate::plain(name, CompletionKind::Module);
            item.detail = Some(path);
            if self.semicolon {
                item.insertion = Some(format!("{};", item.label));
            }
            item
        }))
    }
}
