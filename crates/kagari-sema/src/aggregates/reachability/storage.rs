//! Adaptive filter rows and a single FIFO budget shared by both representations.

use super::{ModuleIdx, SccId};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    mem::{size_of, size_of_val},
    sync::Arc,
};

/// Position independent of the row's address so an iterator can own the row.
#[derive(Default)]
pub(super) struct ModuleCursor {
    next: usize,
    pending_bits: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ModuleFilter {
    Sorted(Box<[ModuleIdx]>),
    Dense {
        module_count: usize,
        words: Box<[u64]>,
    },
}

impl ModuleFilter {
    pub(super) fn from_ordinals(
        module_count: usize,
        len: usize,
        modules: impl IntoIterator<Item = ModuleIdx>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let word_count = module_count.div_ceil(64);
        if word_count * size_of::<u64>() < len * size_of::<ModuleIdx>() {
            let mut words = vec![0; word_count].into_boxed_slice();
            for module in modules {
                cancel.check()?;
                let ordinal = module.offset();
                words[ordinal / 64] |= 1 << (ordinal % 64);
            }
            Ok(Self::Dense {
                module_count,
                words,
            })
        } else {
            // Insertion orders the sparse row without an uncancellable sort.
            let mut sorted = BTreeSet::new();
            for module in modules {
                cancel.check()?;
                sorted.insert(module);
            }
            let mut ordinals = Vec::with_capacity(sorted.len());
            for module in sorted {
                cancel.check()?;
                ordinals.push(module);
            }
            Ok(Self::Sorted(ordinals.into_boxed_slice()))
        }
    }

    pub(super) fn contains(&self, module: ModuleIdx) -> bool {
        match self {
            Self::Sorted(modules) => modules.binary_search(&module).is_ok(),
            Self::Dense {
                module_count,
                words,
            } => {
                let ordinal = module.offset();
                ordinal < *module_count && (words[ordinal / 64] >> (ordinal % 64)) & 1 != 0
            }
        }
    }

    pub(super) fn next_module(&self, cursor: &mut ModuleCursor) -> Option<ModuleIdx> {
        match self {
            Self::Sorted(modules) => {
                let module = *modules.get(cursor.next)?;
                cursor.next += 1;
                Some(module)
            }
            Self::Dense { words, .. } => {
                while cursor.pending_bits == 0 {
                    cursor.pending_bits = *words.get(cursor.next)?;
                    cursor.next += 1;
                }
                let bit = cursor.pending_bits.trailing_zeros() as usize;
                cursor.pending_bits &= cursor.pending_bits - 1;
                Some(ModuleIdx::at((cursor.next - 1) * 64 + bit))
            }
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        matches!(self, Self::Sorted(modules) if modules.is_empty())
    }

    pub(super) fn intersect(
        &self,
        other: &Self,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        match (self, other) {
            (Self::Sorted(left), Self::Sorted(right)) if left.len() > right.len() => {
                Self::intersect_sorted(right, self, cancel)
            }
            (Self::Sorted(modules), other) | (other, Self::Sorted(modules)) => {
                Self::intersect_sorted(modules, other, cancel)
            }
            (
                Self::Dense {
                    module_count,
                    words,
                },
                Self::Dense {
                    module_count: other_count,
                    words: other_words,
                },
            ) => {
                debug_assert_eq!(module_count, other_count);
                let mut result = Vec::with_capacity(words.len());
                let mut nonempty = false;
                for (&left, &right) in words.iter().zip(other_words.iter()) {
                    cancel.check()?;
                    let word = left & right;
                    nonempty |= word != 0;
                    result.push(word);
                }
                Ok(if nonempty {
                    Self::Dense {
                        module_count: *module_count,
                        words: result.into_boxed_slice(),
                    }
                } else {
                    Self::Sorted(Box::default())
                })
            }
        }
    }

    fn intersect_sorted(
        modules: &[ModuleIdx],
        other: &Self,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut result = Vec::new();
        for &module in modules {
            cancel.check()?;
            if other.contains(module) {
                result.push(module);
            }
        }
        Ok(Self::Sorted(result.into_boxed_slice()))
    }

    fn cache_bytes(&self) -> usize {
        // Charge the boxed payload and the shared row (including Arc's counters).
        // The FIFO and map index add O(entries) container overhead separately.
        let payload = match self {
            Self::Sorted(modules) => size_of_val(modules.as_ref()),
            Self::Dense { words, .. } => size_of_val(words.as_ref()),
        };
        payload + size_of::<Self>() + 2 * size_of::<usize>()
    }
}

pub(super) enum Row {
    Shared(Arc<ModuleFilter>),
    Transient(ModuleFilter),
}

impl Row {
    pub(super) fn filter(&self) -> &ModuleFilter {
        match self {
            Self::Shared(filter) => filter,
            Self::Transient(filter) => filter,
        }
    }
}

#[derive(Default)]
pub(super) struct Cache {
    rows: HashMap<SccId, Arc<ModuleFilter>>,
    order: VecDeque<SccId>,
    // Charge only resident rows. After eviction an active scope may still own the Arc.
    bytes: usize,
}

impl Cache {
    pub(super) fn get(&self, component: SccId) -> Option<Arc<ModuleFilter>> {
        self.rows.get(&component).cloned()
    }

    pub(super) fn fits(limit: usize, row: &ModuleFilter) -> bool {
        row.cache_bytes() <= limit
    }

    /// Publishes a completed row or uses the winner of a concurrent build.
    pub(super) fn insert(
        &mut self,
        limit: usize,
        component: SccId,
        row: Arc<ModuleFilter>,
    ) -> Arc<ModuleFilter> {
        if let Some(existing) = self.get(component) {
            return existing;
        }
        let bytes = row.cache_bytes();
        while self.bytes > limit - bytes {
            let oldest = self.order.pop_front().expect("charged cache row");
            let removed = self.rows.remove(&oldest).expect("indexed cache row");
            self.bytes -= removed.cache_bytes();
        }
        self.order.push_back(component);
        self.rows.insert(component, row.clone());
        self.bytes += bytes;
        row
    }

    #[cfg(test)]
    pub(super) fn stats(&self) -> (usize, usize) {
        (self.bytes, self.rows.len())
    }
}
