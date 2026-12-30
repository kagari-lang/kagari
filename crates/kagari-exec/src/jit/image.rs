//! Storage for one compiled unit. Compaction preserves the original body IDs.
use super::{Assumption, JitCode, JitEntry, JitEntryFn, JitImage, JitLeafFn};
use crate::{abi::native::NativeCodeOwner, roots};
use std::{mem::size_of_val, sync::Arc};

#[derive(Debug)]
pub(super) enum Entries {
    Dense(Box<[Option<JitEntry>]>),
    Sparse {
        body_count: usize,
        by_body: Box<[(usize, JitEntry)]>,
    },
}

impl JitEntry {
    /// # Safety
    /// The function must implement the JIT ABI for its exact projected body,
    /// report its word PCs and bound its complete physical reach by a nonzero
    /// `stack_bytes`. Zero denotes missing evidence and prohibits entry.
    /// Include linkage, saves, alignment, outgoing areas, transient probes,
    /// adapters and every unchecked descendant. Caller-owned incoming areas
    /// and the separately reserved Runtime helper margin are excluded.
    /// Direct calls must admit machine space before entry and keep the
    /// selected target alive. Initialize each mapped home before its call,
    /// protect outgoing roots through handoff, and commit results only on
    /// success. Include each unconditionally reserved child's peak in the
    /// caller's stack bound. No machine frame or raw address may escape the
    /// invocation.
    /// `code_bytes` includes private implementations and entry adapters.
    /// The general entry must permit rebinding every ordinary call.
    pub unsafe fn new(function: JitEntryFn, stack_bytes: usize, code_bytes: usize) -> Self {
        let general = JitCode {
            function,
            stack_bytes,
        };
        Self {
            #[cfg(feature = "jit-dump")]
            direct_decisions: Box::default(),
            general,
            current: general,
            retained_current: false,
            assumptions: Box::default(),
            local_roots: None,
            leaf: None,
            code_bytes,
        }
    }

    /// Install a distinct current implementation for the same body.
    ///
    /// # Safety
    /// All [Self::new] obligations apply with the additional guarantee
    /// that this invocation has current-image permission.
    /// With `retained_current`, the same definition and bindings may also
    /// execute under the original generation with no binding
    /// tables or active-only callbacks.
    /// The bound and text size cover this implementation independently.
    pub unsafe fn with_current(
        mut self,
        function: JitEntryFn,
        stack_bytes: usize,
        code_bytes: usize,
        retained_current: bool,
    ) -> Self {
        self.retained_current = retained_current;
        self.current = JitCode {
            function,
            stack_bytes,
        };
        self.code_bytes += code_bytes;
        self
    }

    /// Attach the current implementation's dependencies before publication.
    ///
    /// # Safety
    /// The list must cover [Self::assumptions] for this entry and its export.
    pub unsafe fn with_assumptions(mut self, inputs: Box<[Assumption]>) -> Self {
        self.assumptions = inputs;
        self
    }

    /// Unique compilation inputs and private transfers used by the current entry
    /// or its exported leaf. Includes absorbed implementations even without
    /// a standalone entry. Follow linked dependencies in this same image
    /// through cycles, independent of each target's public eligibility.
    /// The general entry needs none of these bindings.
    pub fn assumptions(&self) -> &[Assumption] {
        &self.assumptions
    }

    /// Attach local root maps and an optional private export.
    ///
    /// # Safety
    /// All ordinary binding indices must be stable slots with the
    /// linked signatures. Null bindings preserve the original call.
    /// The export must implement [JitLeafFn] for this body with a nonzero
    /// stack bound, no frame publication, literals or stateful transitions.
    /// These guarantees cover every nested private call in the export.
    /// An attached map must match the exact local prefix and cover every
    /// root readable before replacement, including active operands until
    /// the callee owns the arguments and any receiver prefix.
    pub unsafe fn with_linkage(
        mut self,
        local_roots: Option<Arc<roots::LocalRoots>>,
        leaf: Option<(JitLeafFn, usize)>,
    ) -> Self {
        self.local_roots = local_roots;
        self.leaf = leaf;
        self
    }

    /// Absent for entries without local root maps.
    pub fn local_roots(&self) -> Option<&Arc<roots::LocalRoots>> {
        self.local_roots.as_ref()
    }

    pub fn leaf(&self) -> Option<(JitLeafFn, usize)> {
        self.leaf
    }

    /// The current entry can run under a retained generation if its exact
    /// definition and all compiled dependencies are still installed.
    pub fn allows_retained_current(&self) -> bool {
        self.retained_current
    }

    /// Select once for the invocation, before checking machine headroom.
    pub fn select(&self, active: bool) -> &JitCode {
        if active { &self.current } else { &self.general }
    }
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
            checked_stack_bytes: None,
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

    /// Mark a finalized image with physical caller-side admission.
    ///
    /// # Safety
    /// Every non-prepaid private edge must check caller SP against the
    /// invocation limit and the pinned target's complete post-layout bound
    /// before entry. Binding permissions are not byte proofs.
    /// The image owner pins `bytes` of immutable bound data with its code.
    pub unsafe fn with_stack_checks(mut self, bytes: usize) -> Self {
        self.checked_stack_bytes = Some(bytes);
        self
    }

    pub fn checks_stack(&self) -> bool {
        self.checked_stack_bytes.is_some()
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

    /// Entry, origin and stack tables plus the frozen PC directory payload.
    /// Excludes shared local-root maps, allocator overhead and machine code.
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
        let mut bytes =
            entries + size_of_val(self.functions()) + self.checked_stack_bytes.unwrap_or(0);
        for function in self.functions() {
            // One absolute key and one owning batch pointer per return PC.
            // The tier charges this once, not once per sharing snapshot.
            bytes += function.returns.len() * size_of::<(usize, Arc<()>)>()
                + size_of_val(function.returns.as_ref())
                + size_of_val(function.stack_maps.as_ref())
                + size_of_val(function.faults.as_ref())
                + size_of_val(function.positions.as_ref());
            for map in &function.stack_maps {
                bytes += size_of_val(map.roots.as_ref());
            }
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
