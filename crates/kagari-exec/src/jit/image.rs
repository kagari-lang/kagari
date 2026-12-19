//! Storage for one compiled unit. Compaction preserves the original body IDs.
use super::{JitEntry, JitImage};
use crate::abi::native::NativeCodeOwner;
use std::{mem::size_of_val, sync::Arc};

#[derive(Debug)]
pub(super) enum Entries {
    Dense(Box<[Option<JitEntry>]>),
    Sparse {
        body_count: usize,
        by_body: Box<[(usize, JitEntry)]>,
    },
}

impl JitImage {
    /// Build a dense image in projection order.
    ///
    /// # Safety
    /// The owner must retain the immutable machine code and dependencies of
    /// every entry. The table must correspond to the exact projected body order.
    pub unsafe fn new(entries: Vec<Option<JitEntry>>, owner: Arc<dyn NativeCodeOwner>) -> Self {
        Self {
            largest_frame: entries
                .iter()
                .flatten()
                .map(|entry| entry.current.stack_bytes)
                .max()
                .unwrap_or_default(),
            entries: Entries::Dense(entries.into_boxed_slice()),
            functions: Box::default(),
            _owner: owner,
        }
    }

    /// Keep only populated entries after checking a tiered compilation.
    /// Entry lookup and machine origins still use the original body indices.
    #[must_use]
    pub fn into_sparse(mut self) -> Self {
        if let Entries::Dense(entries) = self.entries {
            let body_count = entries.len();
            let by_body = entries
                .into_iter()
                .enumerate()
                .filter_map(|(body, entry)| Some((body, entry?)))
                .collect();
            self.entries = Entries::Sparse {
                body_count,
                by_body,
            };
        }
        self
    }

    /// Worst machine bound among entries eligible for private dispatch.
    pub fn largest_frame(&self) -> usize {
        self.largest_frame
    }

    /// Length of the compiler input, including holes and retained callers.
    pub fn body_count(&self) -> usize {
        match &self.entries {
            Entries::Dense(entries) => entries.len(),
            Entries::Sparse { body_count, .. } => *body_count,
        }
    }

    /// Number of function indices backed by machine code.
    pub fn entry_count(&self) -> usize {
        match &self.entries {
            Entries::Dense(entries) => entries.iter().flatten().count(),
            Entries::Sparse { by_body, .. } => by_body.len(),
        }
    }

    /// Total emitted machine text, including prologues (not allocation size).
    pub fn code_bytes(&self) -> usize {
        match &self.entries {
            Entries::Dense(entries) => entries.iter().flatten().map(|entry| entry.code_bytes).sum(),
            Entries::Sparse { by_body, .. } => {
                by_body.iter().map(|(_, entry)| entry.code_bytes).sum()
            }
        }
    }

    /// Bytes in the owned entry and origin tables, excluding shared root
    /// maps, executable memory and backend bookkeeping.
    pub fn table_bytes(&self) -> usize {
        let entries = match &self.entries {
            Entries::Dense(entries) => {
                size_of_val(entries.as_ref())
                    + entries
                        .iter()
                        .flatten()
                        .map(|entry| size_of_val(entry.assumptions()))
                        .sum::<usize>()
            }
            Entries::Sparse { by_body, .. } => {
                size_of_val(by_body.as_ref())
                    + by_body
                        .iter()
                        .map(|(_, entry)| size_of_val(entry.assumptions()))
                        .sum::<usize>()
            }
        };
        let mut bytes = entries + size_of_val(self.functions());
        for function in self.functions() {
            bytes += size_of_val(function.returns.as_ref())
                + size_of_val(function.faults.as_ref())
                + size_of_val(function.positions.as_ref());
        }
        bytes
    }

    /// Look up an exact compiler input index. Missing bodies have no entry.
    pub fn entry(&self, index: usize) -> Option<&JitEntry> {
        match &self.entries {
            Entries::Dense(entries) => entries.get(index)?.as_ref(),
            Entries::Sparse { by_body, .. } => {
                let position = by_body
                    .binary_search_by_key(&index, |(body, _)| *body)
                    .ok()?;
                Some(&by_body[position].1)
            }
        }
    }
}
