//! One resumable dependency traversal per importing module.

use crate::function::MirModule;
use indexmap::IndexSet;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use std::{cell::RefCell, collections::HashMap};

pub(super) struct Visibility<'a> {
    importer: usize,
    all: bool,
    modules: &'a [&'a MirModule],
    indices: &'a HashMap<ModuleIdentity, usize>,
    cancel: &'a CancellationToken,
    // Reference walkers, bindings and native selection borrow the same
    // importer. Never hold the scratch borrow across a caller callback.
    frontier: RefCell<Frontier>,
}

#[derive(Default)]
struct Frontier {
    seen: IndexSet<usize>,
    next: usize,
    edge: usize,
}

impl<'a> Visibility<'a> {
    pub(super) fn new(
        importer: usize,
        all: bool,
        modules: &'a [&'a MirModule],
        indices: &'a HashMap<ModuleIdentity, usize>,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            importer,
            all,
            modules,
            indices,
            cancel,
            frontier: RefCell::default(),
        }
    }

    pub(super) fn contains(&self, owner: usize) -> bool {
        if self.all || owner == self.importer {
            return true;
        }
        let mut frontier = self.frontier.borrow_mut();
        if frontier.seen.is_empty() {
            frontier.seen.insert(self.importer);
        }
        while !frontier.seen.contains(&owner) {
            if !self.advance(&mut frontier) {
                return false;
            }
        }
        true
    }

    fn advance(&self, frontier: &mut Frontier) -> bool {
        while let Some(&index) = frontier.seen.get_index(frontier.next) {
            let dependencies = &self.modules[index].dependencies;
            while let Some(dependency) = dependencies.get(frontier.edge) {
                if self.cancel.check().is_err() {
                    return false;
                }
                frontier.edge += 1;
                if frontier.seen.insert(self.indices[dependency]) {
                    return true;
                }
            }
            frontier.next += 1;
            frontier.edge = 0;
        }
        false
    }

    pub(super) fn modules(&self) -> impl Iterator<Item = &'a MirModule> + '_ {
        (0..self.modules.len()).map_while(|position| {
            if self.cancel.check().is_err() {
                return None;
            }
            if self.all {
                return Some(self.modules[position]);
            }
            let mut frontier = self.frontier.borrow_mut();
            if frontier.seen.is_empty() {
                frontier.seen.insert(self.importer);
            }
            while position >= frontier.seen.len() {
                if !self.advance(&mut frontier) {
                    return None;
                }
            }
            Some(self.modules[frontier.seen[position]])
        })
    }
}
