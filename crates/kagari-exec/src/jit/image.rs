//! Storage for one compiled unit. Compaction preserves the original body IDs.
use super::{
    Assumption, JitCode, JitCore, JitEntry, JitEntryFn, JitImage, JitLeafFn, origins::Part,
};
use crate::{abi::native::NativeCodeOwner, roots};
use std::{mem::size_of_val, sync::Arc};

#[derive(Debug)]
pub(super) enum Entries {
    ProofSkipped(usize),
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
    /// `code_bytes` charges only this C definition. Core text belongs to its range.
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
            current: Some(general),
            retained_current: false,
            assumptions: Box::default(),
            local_roots: None,
            leaf: None,
            code_bytes,
        }
    }

    /// A fallback pending recovery, not an assumption-free current copy.
    ///
    /// # Safety
    /// The general implementation must satisfy [Self::new].
    pub unsafe fn general_only(
        function: JitEntryFn,
        stack_bytes: usize,
        code_bytes: usize,
    ) -> Self {
        // SAFETY: the caller supplies the same general ABI and bound.
        let mut entry = unsafe { Self::new(function, stack_bytes, code_bytes) };
        entry.current = None;
        entry
    }

    pub fn has_current(&self) -> bool {
        self.current.is_some()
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
        self.current = Some(JitCode {
            function,
            stack_bytes,
        });
        self.code_bytes += code_bytes;
        self
    }

    /// Attach dependencies for an implementation without a separate core.
    ///
    /// # Safety
    /// The list must cover all assumptions of the standalone implementation.
    pub unsafe fn with_assumptions(mut self, inputs: Box<[Assumption]>) -> Self {
        self.assumptions = inputs;
        self
    }

    /// Unique compilation inputs and private transfers used by the current entry
    /// or its exported leaf. Includes absorbed implementations even without
    /// a standalone entry. Follow linked dependencies in this same image
    /// through cycles, independent of each target's public eligibility.
    /// The general entry needs none of these bindings.
    pub fn standalone_assumptions(&self) -> &[Assumption] {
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
        if active {
            self.current.as_ref().unwrap_or(&self.general)
        } else {
            &self.general
        }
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
            checked_stack_bytes: None,
            cores: Box::default(),
            entries: Entries::Dense(entries.into_boxed_slice()),
            functions: Box::default(),
            _owner: owner,
        }
    }

    /// No machine product: an ordinary worker root exceeded the structural
    /// budget. Unlike backend refusal this must not trigger a smaller retry.
    pub fn proof_skipped(body_count: usize, owner: Arc<dyn NativeCodeOwner>) -> Self {
        Self {
            entries: Entries::ProofSkipped(body_count),
            checked_stack_bytes: None,
            cores: Box::default(),
            functions: Box::default(),
            _owner: owner,
        }
    }

    pub fn is_proof_skipped(&self) -> bool {
        matches!(self.entries, Entries::ProofSkipped(_))
    }

    /// Attach machine evidence in strictly increasing compilation-local order.
    ///
    /// # Safety
    /// Each record must match a unique finalized core owned by this image.
    /// Its bound includes unchecked descendants and its assumptions cover
    /// every private transfer and absorbed proof, including any leaf export.
    pub unsafe fn with_cores(mut self, cores: Vec<JitCore>) -> Self {
        self.cores = cores.into_boxed_slice();
        self
    }

    pub fn cores(&self) -> &[JitCore] {
        &self.cores
    }

    pub fn core(&self, body: usize) -> Option<&JitCore> {
        let i = self
            .cores
            .binary_search_by_key(&body, |core| core.body)
            .ok()?;
        Some(&self.cores[i])
    }

    /// A public adapter uses exactly the evidence of the core it enters.
    pub fn assumptions(&self, body: usize) -> Option<&[Assumption]> {
        if let Some(core) = self.core(body) {
            return Some(&core.assumptions);
        }
        Some(self.entry(body)?.standalone_assumptions())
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

    /// Length of the compiler input, including holes and retained callers.
    pub fn body_count(&self) -> usize {
        match &self.entries {
            Entries::ProofSkipped(n) => *n,
            Entries::Dense(entries) => entries.len(),
            Entries::Sparse { body_count, .. } => *body_count,
        }
    }

    /// Number of public C entries, excluding private-only implementations.
    pub fn entry_count(&self) -> usize {
        match &self.entries {
            Entries::ProofSkipped(_) => 0,
            Entries::Dense(entries) => entries.iter().flatten().count(),
            Entries::Sparse { by_body, .. } => by_body.len(),
        }
    }

    /// Total emitted machine text, including prologues (not allocation size).
    pub fn code_bytes(&self) -> usize {
        let private = self
            .functions()
            .iter()
            .filter(|f| matches!(f.part, Part::Core | Part::Worker))
            .map(|f| f.bytes as usize)
            .sum::<usize>();
        let public: usize = match &self.entries {
            Entries::ProofSkipped(_) => 0,
            Entries::Dense(entries) => entries.iter().flatten().map(|entry| entry.code_bytes).sum(),
            Entries::Sparse { by_body, .. } => {
                by_body.iter().map(|(_, entry)| entry.code_bytes).sum()
            }
        };
        public + private
    }

    /// Entry, origin, root-map and stack table payloads.
    /// Excludes shared local-root maps, allocator overhead and machine code.
    pub fn table_bytes(&self) -> usize {
        let entries = match &self.entries {
            Entries::ProofSkipped(_) => 0,
            Entries::Dense(entries) => {
                size_of_val(entries.as_ref())
                    + entries
                        .iter()
                        .flatten()
                        .map(|entry| size_of_val(entry.standalone_assumptions()))
                        .sum::<usize>()
            }
            Entries::Sparse { by_body, .. } => {
                size_of_val(by_body.as_ref())
                    + by_body
                        .iter()
                        .map(|(_, entry)| size_of_val(entry.standalone_assumptions()))
                        .sum::<usize>()
            }
        };
        let mut bytes =
            entries + size_of_val(self.functions()) + self.checked_stack_bytes.unwrap_or(0);
        bytes += size_of_val(self.cores())
            + self
                .cores
                .iter()
                .map(|core| size_of_val(core.assumptions.as_ref()))
                .sum::<usize>();
        for function in self.functions() {
            bytes += size_of_val(function.returns.as_ref())
                + size_of_val(function.wide_roots.as_ref())
                + size_of_val(function.faults.as_ref())
                + size_of_val(function.positions.as_ref());
        }
        bytes
    }

    /// Look up an exact compiler input index. Missing bodies have no entry.
    pub fn entry(&self, index: usize) -> Option<&JitEntry> {
        match &self.entries {
            Entries::ProofSkipped(_) => None,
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
