//! A change set uses local operand directories. Only verification against an
//! eligible base resolves its ordinary references and installed contracts.

mod directory;
pub mod exports;
mod grants;
mod image;
mod resolve;
mod scope;
mod tables;

#[cfg(test)]
mod tests;

use self::directory::{Owner, Records};
use crate::{
    catalog::check,
    native::{
        jit::{ProjectionFacts, ProjectionRequest, project_image},
        scalar::ProjectionError,
    },
    program::{
        CompactFunction, CompactModule, CompactProgram, ModuleRef,
        contract::{Key, Row},
        sections::{Diagnostics, Item, Recipe},
    },
    verify::{Rule, VerifiedCompactParts, VerifiedCompactProgram, VerifyError},
    wire::{CompactCodecError, patch as codec},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    jit::{JitBody, JitImage},
    layout::storage::StorageLayouts,
    native_bundle::ReloadScope,
};
use kagari_types::{
    arithmetic::OverflowPolicy,
    callable::Signature,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use std::{
    collections::{HashMap, HashSet},
    ops::Deref,
    panic,
    sync::Arc,
    thread::{self, Builder},
};
use thiserror::Error;

#[derive(Debug, Default, Clone)]
pub struct Patch {
    pub modules: Vec<Part>,
    pub functions: Vec<Function>,
    pub grants: Vec<Grant>,
    pub recipes: Vec<Recipe>,
    pub extra_layouts: Vec<Ty>,
    pub source_manifest: Option<Diagnostics>,
    pub reflection: Option<Vec<Item>>,
    pub source_text: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct Part {
    pub module: CompactModule,
    pub public_constants: Vec<String>,
    pub cell_refs: Vec<Key>,
    pub row_refs: Vec<(Ty, Ty)>,
    pub import_refs: Vec<ConcreteFunctionIdentity>,
}

impl Part {
    pub fn new(identity: ModuleIdentity) -> Self {
        Self {
            module: CompactModule {
                identity,
                realization_of: None,
                dependencies: Vec::new(),
                layouts: Vec::new(),
                interfaces: Vec::new(),
                exports: Vec::new(),
                structures: Vec::new(),
                enumerations: Vec::new(),
                constants: Vec::new(),
                statics: Vec::new(),
                vtables: Vec::new(),
                native_imports: Vec::new(),
                host_fields: Vec::new(),
            },
            public_constants: Vec::new(),
            cell_refs: Vec::new(),
            row_refs: Vec::new(),
            import_refs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Function {
    Reference(ConcreteFunctionIdentity),
    Replace(CompactFunction),
    Add(CompactFunction),
}

impl Function {
    pub fn identity(&self) -> &ConcreteFunctionIdentity {
        match self {
            Self::Reference(id) => id,
            Self::Replace(body) | Self::Add(body) => &body.identity,
        }
    }

    pub fn body(&self) -> Option<&CompactFunction> {
        match self {
            Self::Reference(_) => None,
            Self::Replace(body) | Self::Add(body) => Some(body),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Grant {
    pub cell: Row,
    pub permitted: Vec<FunctionRef>,
}

#[derive(Debug)]
pub(crate) struct Reference {
    pub(crate) identity: ConcreteFunctionIdentity,
    pub(crate) signature: Signature,
    pub(crate) access: Visibility,
    pub(crate) owner: ModuleRef,
}

#[derive(Default)]
pub(crate) struct Operands<'a> {
    // P4 only covers explicitly supplied parts. ABI completion can append
    // other owners, which retain just their installed dependencies.
    pub(crate) selected: &'a [Vec<ModuleRef>],
    pub(crate) imports_by_owner: Vec<Arc<HashSet<ModuleIdentity>>>,
    pub(crate) layouts: HashSet<Ty>,
    pub(crate) views: HashSet<NominalTy>,
    pub(crate) approved_views: HashSet<NominalTy>,
    pub(crate) cells: HashSet<Row>,
    pub(crate) imports: HashSet<Row>,
    pub(crate) tables: HashSet<Row>,
    // Only the original P3 rowRefs and definitions have local ordinals.
    // ABI resolution can append extra suppliers and even whole modules.
    pub(crate) table_counts: Vec<usize>,
    pub(crate) constants: HashSet<Row>,
    pub(crate) exposed: HashSet<ModuleRef>,
}

impl Operands<'_> {
    pub(crate) fn table_count(&self, owner: usize) -> usize {
        self.table_counts.get(owner).copied().unwrap_or_default()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    #[error(transparent)]
    Codec(#[from] CompactCodecError),
    #[error(transparent)]
    Verify(#[from] VerifyError),
}

/// Stable contracts for one live installation. Cloning pins the immutable
/// owners and shared index roots, never the byte stream or any body.
#[derive(Debug, Clone)]
pub struct Directory {
    scope: Option<ReloadScope>,
    image: Option<Arc<image::Contract>>,
    predecessor: [u8; 32],
    overflow: OverflowPolicy,
    contracts: Contracts,
    storage: StorageLayouts,
}

/// Immutable slot and declaration lookup shared by rewrites and live updates.
/// This index alone cannot verify or publish a patch.
#[derive(Debug, Clone)]
pub struct Contracts {
    owners: Arc<HashMap<ModuleIdentity, Owner>>,
    installed: Records,
}

/// Installation permissions supplied independently of the change set.
pub trait Authority {
    fn writable(&self, owner: &ModuleIdentity) -> bool;

    /// Direct edges of this exact in-memory emission, in patch order.
    /// Each list is sorted by supplier ordinal. Only a checked producer
    /// paired with the candidate can supply it. Bare inputs have no edges
    /// beyond the installed graph.
    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        &[]
    }

    /// Independent evidence for an existing relationship, including exact
    /// trait declaration, closed view, providers, parents and targets.
    /// A fresh receiver also needs this evidence for a first view.
    fn relationship(&self, patch: &Patch, definition: Row) -> bool;

    /// Evidence for local applications without a unique stripped witness.
    fn lexical(&self, patch: &Patch, cell: Row, permitted: &[FunctionRef]) -> bool;
}

/// The linker consumes the ordered supplied bodies and their resolved slots.
/// References follow the bodies in the slot map and never acquire body rows.
#[derive(Debug)]
pub struct VerifiedPatch {
    pub bodies: VerifiedPatchBodies,
    pub slots: Vec<Option<FunctionRef>>,
    pub extension: Extension,
    pub source_text: Option<Vec<String>>,
}

/// Resolved bodies with their checked control flow and the selected Buffer provider.
/// Only linker parts may escape. The operand directory includes installed
/// references and cannot be used to admit a standalone artifact.
#[derive(Debug)]
pub struct VerifiedPatchBodies {
    verified: VerifiedCompactProgram,
    has_buffer: bool,
}

impl VerifiedPatchBodies {
    /// Read the supplied bodies and resolved descriptors before binding.
    /// Original words retain patch-local operands. Use the decoded instructions
    /// from the linker parts for resolved function indices.
    pub fn program(&self) -> &CompactProgram {
        self.verified.program()
    }

    /// Project supplied definitions in their original patch-local order.
    /// Installed references can only be called through the linker.
    pub fn project(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<JitBody>>, ProjectionError> {
        project_image(&self.verified, cancel)
    }

    /// Bind once using patch-local function indices, including installed
    /// references. The installer marks inherited callable entries that need the declared ABI.
    /// Derive VM roots and prepare the requested JIT or mounted AOT projection.
    pub fn prepare_for_link(
        self,
        jit: Option<ProjectionRequest>,
        aot: Option<&JitImage>,
        named: &HashSet<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<(VerifiedCompactParts, ProjectionFacts), ProjectionError> {
        self.verified
            .prepare_for_link(self.has_buffer, jit.is_some(), named, cancel, |product| {
                ProjectionFacts::prepare(product, jit, aot, cancel)
            })
    }
}

/// Private successor roots sharing unchanged contracts with the pinned base.
#[derive(Debug)]
pub struct Extension {
    preserve_image: bool,
    base: [u8; 32],
    next: [u8; 32],
    records: Records,
    storage: StorageLayouts,
}

impl Deref for Directory {
    type Target = Contracts;

    fn deref(&self) -> &Contracts {
        &self.contracts
    }
}

impl Contracts {
    /// Capture just the verified declarations needed for an offline rewrite.
    pub fn for_rebuild(
        verified: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Error> {
        let program = verified.program();
        if program.reload.is_none() {
            return Ok(None);
        }
        Self::capture(program, None, cancel).map(Some)
    }

    fn capture(
        program: &CompactProgram,
        libraries: Option<&HashSet<ModuleIdentity>>,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        Ok(Self {
            owners: Arc::new(directory::owners(program, libraries, cancel)?),
            installed: Records::initial(program, cancel)?,
        })
    }

    pub fn slot(&self, identity: &ConcreteFunctionIdentity) -> Option<FunctionRef> {
        Some(self.installed.contract(identity)?.slot)
    }
}

impl Directory {
    /// Capture once, after independent graph admission and F6 filtering.
    pub fn new(
        verified: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Error> {
        Self::for_installation(verified, None, cancel)
    }

    /// Include the fixed module identities selected by the host even if
    /// the initial executable uses no bodies from some of them. The input
    /// must come from the installed provider images, never the product.
    pub fn for_installation(
        verified: &VerifiedCompactProgram,
        libraries: Option<&HashSet<ModuleIdentity>>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Error> {
        let program = verified.program();
        if program.reload.is_none() {
            return Ok(None);
        }
        let digest = || codec::base(verified, cancel);
        let records = || Contracts::capture(program, libraries, cancel);
        // Both passes borrow the same immutable product. Amortize an
        // optional thread only on large directories. A single large body
        // mostly costs encoding and has very few contracts to overlap.
        let (predecessor, contracts) = if program.functions.len() >= 4096 {
            thread::scope(|scope| -> Result<_, Error> {
                let Ok(worker) = Builder::new().spawn_scoped(scope, digest) else {
                    return Ok((digest()?, records()?));
                };
                let records = records();
                let digest = worker
                    .join()
                    .unwrap_or_else(|cause| panic::resume_unwind(cause));
                Ok((digest?, records?))
            })?
        } else {
            (digest()?, records()?)
        };
        Ok(Some(Self {
            scope: None,
            image: None,
            predecessor,
            overflow: program.overflow,
            contracts,
            storage: verified.storage_layouts().clone(),
        }))
    }

    /// Narrow the authority of both binary and checked patch verification.
    fn with_scope(mut self, scope: ReloadScope) -> Self {
        self.scope = Some(scope);
        self
    }

    fn writable(&self, authority: &impl Authority, owner: &ModuleIdentity) -> bool {
        self.scope
            .as_ref()
            .is_none_or(|scope| scope.writable(owner.package()))
            && authority.writable(owner)
    }

    pub fn predecessor(&self) -> [u8; 32] {
        self.predecessor
    }

    pub fn verify_bytes(
        &self,
        bytes: &[u8],
        authority: &impl Authority,
        has_buffer: bool,
        cancel: &CancellationToken,
    ) -> Result<VerifiedPatch, Error> {
        let (patch, next, decoded) = codec::decode(bytes, self.predecessor, cancel)?;
        self.resolve(patch, next, decoded, authority, has_buffer, cancel)
    }

    pub fn verify(
        &self,
        patch: Patch,
        authority: &impl Authority,
        has_buffer: bool,
        cancel: &CancellationToken,
    ) -> Result<VerifiedPatch, Error> {
        let (next, decoded) = codec::step(&patch, self.predecessor, cancel)?;
        self.resolve(patch, next, decoded, authority, has_buffer, cancel)
    }

    /// Install a verified successor without allocating. The caller owns
    /// the live installation check and serializes the entire publication.
    pub fn commit(
        &mut self,
        extension: Extension,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        Rule::Update.require(self.predecessor == extension.base, "stale patch")?;
        check(cancel)?;
        if !extension.preserve_image {
            self.image = None;
        }
        self.contracts.installed = extension.records;
        self.storage = extension.storage;
        self.predecessor = extension.next;
        Ok(())
    }
}

impl Patch {
    pub fn encode(
        &self,
        predecessor: [u8; 32],
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, CompactCodecError> {
        codec::encode(self, predecessor, cancel)
    }
}
