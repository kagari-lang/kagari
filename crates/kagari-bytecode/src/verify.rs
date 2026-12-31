//! Independent admission for compact executable products.

pub(super) mod closures;
mod demand;
pub(crate) mod flow;
pub mod frame;
pub mod groups;
mod host_free;
pub mod iteration;
pub mod layout;
pub mod lazy;
mod lifetimes;
mod liveness;
pub(crate) mod operands;
mod origins;
pub mod positions;
mod product;
pub mod rebuild;
mod receiver;
pub(crate) mod roots;
mod structure;
mod tail;

#[cfg(test)]
mod tests;

use self::{
    iteration::Iteration,
    layout::{EnumStorage, ModuleLayout},
    lazy::LazyDiagnostics,
    origins::Diagnostics,
    positions::InstructionStarts,
    product::Product,
    structure::{VerifiedBody, verify_function},
};
use crate::{
    catalog,
    patch::{Operands, Reference},
    program::contract::{Call, Layout, Native, Row, Static, Table},
    program::sections::CheckedSections,
    program::{
        CompactFunction, CompactProgram, CompactVTable, LocalKind, ModuleRef, Origin, SwitchTable,
    },
    wire::decode::DebugSection,
    word::{DecodedInstruction, MAX_FUNCTION_WORDS, decode_at},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
    parallel::try_for_each_ordered,
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout, logical::Applications, storage::StorageLayouts},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::{HashMap, HashSet},
    fmt, mem,
    num::NonZeroUsize,
    sync::Arc,
};
use thiserror::Error;

/// Reference-local liveness while a verified `Await` is pending.
#[derive(Debug)]
pub struct ParkLiveness {
    /// Function-relative word PC of the instruction start (including a `Wide` prefix).
    pub pc: u32,
    /// Original decoded operation in this function. Its input identifies
    /// the awaitable. Its write, if any, defines the successful resume value.
    pub ordinal: u32,
    program: Option<Arc<liveness::Maps>>,
    watched: Option<Arc<liveness::Maps>>,
    host_free: Option<Arc<Vec<u64>>>,
}

impl ParkLiveness {
    /// Whether this reference local can skip the Host walk, independently of
    /// program and watch liveness. This never removes a GC root.
    pub fn definitely_host_free(&self, local: usize) -> bool {
        self.host_free
            .as_ref()
            .and_then(|words| words.get(local / 64))
            .is_some_and(|bits| bits & (1 << (local % 64)) != 0)
    }

    /// Program and disjoint debugger-only demand for one reference word.
    /// Bit `slot % 64` in word `slot / 64` identifies the local. Missing words
    /// are zero. Killing the result excludes its old value from program
    /// demand, but a pre-operation watch can still observe that value.
    pub fn words(&self, word: usize) -> [u64; 2] {
        let program = self
            .program
            .as_ref()
            .map_or(0, |maps| maps.word(word, self.ordinal));
        let watched = self
            .watched
            .as_ref()
            .map_or(0, |maps| maps.word(word, self.ordinal));
        [program, watched & !program]
    }
}

/// Chapter 11 rule for a failed executable or diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Type,
    Link,
    Word,
    Edge,
    Flow,
    Root,
    Metadata,
    Relocation,
    Update,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Type => "V-TYPE",
            Self::Link => "V-LINK",
            Self::Word => "V-WORD",
            Self::Edge => "V-EDGE",
            Self::Flow => "V-FLOW",
            Self::Root => "V-ROOT",
            Self::Metadata => "V-META",
            Self::Relocation => "F5",
            Self::Update => "V-UPDATE",
        })
    }
}

/// Graph directory entry containing the rejected contract or operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    Program,
    Module(usize),
    Function(usize),
}

/// Offsets refer to final words, independent of any optional source map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Site {
    pub record: Record,
    pub pc: Option<u32>,
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.record {
            Record::Program => f.write_str("program")?,
            Record::Module(index) => write!(f, "M{index}")?,
            Record::Function(index) => write!(f, "F{index}")?,
        }
        if let Some(pc) = self.pc {
            write!(f, " PC {pc}")?;
        }
        Ok(())
    }
}

/// A compact product failed admission. No partial verification seal is returned.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    #[error("invalid compact product [{rule} {site}] {reason}")]
    InvalidProduct {
        rule: Rule,
        site: Site,
        reason: &'static str,
    },
    #[error("compact verification limit exceeded [F7] {0}")]
    Limit(&'static str),
    #[error("compact verification cancelled")]
    Cancelled,
}

impl Rule {
    pub(crate) const fn invalid(self, reason: &'static str) -> VerifyError {
        VerifyError::InvalidProduct {
            rule: self,
            site: Site {
                record: Record::Program,
                pc: None,
            },
            reason,
        }
    }

    pub(crate) fn require(self, valid: bool, reason: &'static str) -> Result<(), VerifyError> {
        if valid {
            Ok(())
        } else {
            Err(self.invalid(reason))
        }
    }
}

impl VerifyError {
    pub(crate) fn at(mut self, record: Record) -> Self {
        if let Self::InvalidProduct { site, .. } = &mut self {
            site.record = record;
        }
        self
    }

    pub(crate) fn at_pc(mut self, pc: usize) -> Self {
        if let Self::InvalidProduct { site, .. } = &mut self {
            site.pc = Some(pc as u32);
        }
        self
    }
}

/// A generated body's verified lexical capture prefix.
#[derive(Debug)]
pub struct ClosureEntry {
    entry_pc: usize,
    refs: usize,
    scalars: usize,
    captures: Box<[SlotType]>,
    host_free: bool,
}

impl ClosureEntry {
    /// Whether the exact capture prefix of this body excludes reachable Host
    /// proxies. This says nothing about other closures of the same signature.
    pub fn definitely_host_free(&self) -> bool {
        self.host_free
    }

    /// First executable word PC, after the capture declarations.
    pub fn entry_pc(&self) -> usize {
        self.entry_pc
    }

    /// Exact carriers in capture order, including `Cell` versus ordinary values.
    pub fn captures(&self) -> &[SlotType] {
        &self.captures
    }

    /// Incoming capture prefix lengths `(refs, scalars)`. Bind user parameters
    /// after these slots, using the body's user-only signature.
    pub fn capture_counts(&self) -> (usize, usize) {
        (self.refs, self.scalars)
    }
}

/// A verified scalar-only self-call followed by its ordinary fallback return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTailCall {
    /// Word PC of the original call and its mandatory semantic origin.
    pub call_pc: usize,
    /// Word PC of the unchanged return, reached only by the call's fallthrough.
    pub return_pc: usize,
}

/// One dynamic call whose receiver has a unique constructor in this body.
/// Both ordinals index this product's decoded instructions, including capture
/// declarations. A constructor can execute repeatedly with different objects.
/// This does not establish non-escape, capture contents or a cross-image target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownReceiver {
    pub function: FunctionRef,
    pub call: u32,
    pub constructor: u32,
}

/// Short-lived projection inputs. Only native selection touches these
/// maps. The linker consumes the canonical banks, PCs and root liveness.
#[derive(Debug)]
struct NativeInput {
    flow: flow::VerifiedFlow,
    decoded: Vec<DecodedInstruction>,
    iteration: Option<Iteration>,
}

/// An immutable compact product with independently verified tables and code.
#[derive(Debug)]
pub struct VerifiedCompactProgram {
    diagnostics_preserved: bool,
    editable_homes: HashMap<FunctionRef, Box<[usize]>>,
    lazy_diagnostics: Option<Arc<LazyDiagnostics>>,
    program: CompactProgram,
    iterations: HashMap<FunctionRef, Iteration>,
    groups: HashMap<FunctionRef, groups::Groups>,
    native_inputs: HashMap<FunctionRef, NativeInput>,
    frames: HashMap<FunctionRef, Box<frame::Frame>>,
    pub(crate) applications: Arc<Applications>,
    pub(crate) storage_layouts: StorageLayouts,
    layouts: Vec<ModuleLayout>,
    layout_definitions: HashMap<Ty, Row>,
    enum_storage: HashMap<Ty, EnumStorage>,
    decoded: Vec<Vec<DecodedInstruction>>,
    starts: Vec<InstructionStarts>,
    relocates: Vec<bool>,
    known_receivers: Vec<KnownReceiver>,
    length_bindings: Vec<(u32, u32)>,
    flow: Vec<flow::VerifiedFlow>,
    owners: Vec<ModuleRef>,
    vtable_abis: Vec<Vec<VerifiedVTableAbi>>,
    closures: Vec<Option<ClosureEntry>>,
    park_liveness: Vec<Box<[ParkLiveness]>>,
    self_tail_calls: Vec<Box<[SelfTailCall]>>,
}

/// Owned executable and admission facts, extracted without cloning.
/// The derived tables describe only the unchanged `program`. These editable
/// parts cannot be used to construct a verification seal.
#[derive(Debug)]
#[non_exhaustive]
pub struct VerifiedCompactParts {
    pub program: CompactProgram,
    /// Host-authorized indices into each original body's verified Watch intervals.
    /// Missing bodies and records are read-only. Never serialized.
    pub editable_homes: HashMap<FunctionRef, Box<[usize]>>,
    /// Execution-only origins keyed by original function index, before relocation.
    pub lazy_diagnostics: Option<Arc<LazyDiagnostics>>,
    /// Execution-only private iteration plans indexed by original body.
    pub iterations: HashMap<FunctionRef, Iteration>,
    /// Linked by-value homes and call windows, keyed by verified wire body.
    pub groups: HashMap<FunctionRef, groups::Groups>,
    /// Type-driven VM placements. Missing entries use the Compact banks directly.
    pub frames: HashMap<FunctionRef, Box<frame::Frame>>,
    /// Admitted element domains, retained by the owning code lease.
    pub storage_layouts: StorageLayouts,
    pub layouts: Vec<ModuleLayout>,
    /// Canonical definition row for each nominal layout in `program`.
    pub layout_definitions: HashMap<Ty, Row>,
    /// Physical enum carriers bound to the selected installation by `prepare_for_link`.
    pub enum_storage: HashMap<Ty, EnumStorage>,
    /// Each entry is in word-PC order and indexed by program-wide `FunctionRef`.
    pub decoded: Vec<Vec<DecodedInstruction>>,
    /// The original instruction boundaries for each decoded body.
    pub starts: Vec<InstructionStarts>,
    /// Receiver sources in function and instruction order. No wire metadata.
    pub known_receivers: Vec<KnownReceiver>,
    /// Owning module of each program-wide `FunctionRef`.
    pub owners: Vec<ModuleRef>,
    /// Per module and vtable index, the exact checked interface application.
    pub vtable_abis: Vec<Vec<VerifiedVTableAbi>>,
    /// Capture layouts indexed by program-wide `FunctionRef`.
    pub closures: Vec<Option<ClosureEntry>>,
    /// One PC-ordered slice of `Await` masks per program-wide `FunctionRef`.
    /// Bodies without `Await` have an empty slice.
    pub park_liveness: Vec<Box<[ParkLiveness]>>,
    /// Frame-reuse candidates indexed by program-wide `FunctionRef`.
    pub self_tail_calls: Vec<Box<[SelfTailCall]>>,
}

/// Exact, substituted types of one independently checked module-local vtable.
#[derive(Debug)]
pub struct VerifiedVTableAbi {
    /// For a foreign alias, the verified supplier module and physical table index.
    pub supplier: Option<(ModuleRef, usize)>,
    /// The closed concrete receiver.
    pub receiver: Ty,
    /// Exact physical supplier and row of each applied parent, excluding
    /// self. An imported operand uses its supplier's sequence.
    pub ancestors: Box<[(ModuleRef, usize)]>,
    /// The closed interface view, including associated outputs.
    pub interface: Ty,
}

/// Physical supplier of a checked box, including its applied ancestry.
#[derive(Clone, Copy)]
pub(crate) struct Supplier<'a> {
    program: &'a VerifiedCompactProgram,
    owner: ModuleRef,
    index: usize,
    pub(crate) abi: &'a VerifiedVTableAbi,
}

impl<'a> Supplier<'a> {
    pub(crate) fn table(self, ancestor: u16) -> Option<&'a Table> {
        let (module, row) = match ancestor {
            0 => (self.owner, self.index),
            n => *self.abi.ancestors.get(usize::from(n) - 1)?,
        };
        self.program.program.modules[module.index()]
            .vtables
            .get(row)
            .and_then(CompactVTable::definition)
    }
}

struct Admission {
    layout_definitions: HashMap<Ty, Row>,
    vtable_abis: Vec<Vec<VerifiedVTableAbi>>,
    closures: Vec<Option<ClosureEntry>>,
    bodies: Vec<VerifiedBody>,
    diagnostics: Diagnostics,
    sections: CheckedSections,
}

impl Admission {
    fn collect(
        catalog: catalog::AdmittedCatalog<'_>,
        mut decoded: Option<Vec<Vec<DecodedInstruction>>>,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let catalog::AdmittedCatalog {
            graph,
            vtables: vtable_abis,
        } = catalog;
        let program = graph.program;
        let prelude = observe::span("compact.prelude");
        let closures = closures::collect(program, decoded.as_deref(), cancel)?;
        let product = Product::new(graph, &closures, &vtable_abis);
        let mut bodies = allocate(program.functions.len(), "verified bodies")?;
        let initial = Diagnostics::from_program(program, cancel)?;
        let mut diagnostics = initial;
        drop(prelude);
        let stage = observe::span("compact.bodies");
        // Bodies own their execution and optional watch budgets. Amortize
        // ordered handoff over a slice of adjacent functions.
        const GROUP: usize = 128;
        let mut instructions = decoded.as_deref_mut().unwrap_or_default().chunks_mut(GROUP);
        let groups = program
            .functions
            .chunks(GROUP)
            .enumerate()
            .map(|(batch, chunk)| (batch, chunk, instructions.next()));
        try_for_each_ordered(
            jobs,
            groups,
            |scratch: &mut Option<Diagnostics>, (batch, chunk, mut prior)| {
                // Each worker claims groups in increasing order. A downgrade
                // already seen here applies to every later group it claims.
                let state = scratch.get_or_insert(initial);
                let mut results = allocate(chunk.len(), "verified bodies")?;
                for (offset, body) in chunk.iter().enumerate() {
                    cancel.check().map_err(|_| VerifyError::Cancelled)?;
                    let index = batch * GROUP + offset;
                    let mut budget = Budget::for_body(body, cancel);
                    let words = prior.as_deref_mut().map(|p| mem::take(&mut p[offset]));
                    results.push(
                        verify_function(&product, index, words, state, &mut budget)
                            .map_err(|error| error.at(Record::Function(index)))?,
                    );
                }
                Ok((*state, results))
            },
            |(state, results)| {
                diagnostics = diagnostics.max(state);
                bodies.extend(results);
                Ok(())
            },
        )?;
        drop(stage);
        let _stage = observe::span("compact.sections");
        // One rejected watch strips the optional masks from every group.
        if diagnostics != Diagnostics::Complete {
            for body in &mut bodies {
                cancel.check().map_err(|_| VerifyError::Cancelled)?;
                for park in &mut body.park_liveness {
                    cancel.check().map_err(|_| VerifyError::Cancelled)?;
                    park.watched = None;
                }
            }
        }
        Ok(Self {
            sections: program.check_sections(product.graph(), cancel)?,
            layout_definitions: product.into_layouts(),
            vtable_abis,
            closures,
            bodies,
            diagnostics,
        })
    }
}

/// Decode once before P3 operand relocation. The patch resolver preserves
/// instruction boundaries, changing only the resolved function operands.
pub(crate) fn decode_body(
    function: &CompactFunction,
    cancel: &CancellationToken,
) -> Result<Vec<DecodedInstruction>, VerifyError> {
    let words = &function.words;
    if words.len() > MAX_FUNCTION_WORDS {
        return Err(VerifyError::Limit("compact function words"));
    }
    let mut decoded = Vec::new();
    let mut pc = 0;
    while pc < words.len() {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        let instruction = decode_at(words, pc).map_err(|_| {
            Rule::Word
                .invalid("invalid instruction word encoding")
                .at_pc(pc)
        })?;
        pc = instruction.next_pc;
        decoded
            .try_reserve(1)
            .map_err(|_| VerifyError::Limit("decoded body"))?;
        decoded.push(instruction);
    }
    // Admission keeps completed bodies alive through linking, including
    // those decoded before patch relocation. Release growth capacity now.
    decoded.shrink_to_fit();
    Ok(decoded)
}

/// Verify only the supplied bodies against the resolved P3 operand directory.
/// The directory is incomplete. Keep the result private to patch preparation
/// so an independently executable program cannot be obtained from it.
pub(crate) fn verify_patch(
    program: CompactProgram,
    references: &[Reference],
    facts: &Operands,
    decoded: Vec<Vec<DecodedInstruction>>,
    storage: StorageLayouts,
    cancel: &CancellationToken,
) -> Result<VerifiedCompactProgram, VerifyError> {
    let catalog = catalog::verify_product(&program, Some((references, facts)), cancel)?;
    Rule::Word.require(
        decoded.len() == program.functions.len(),
        "patch body directory",
    )?;
    let admission = Admission::collect(catalog, Some(decoded), NonZeroUsize::MIN, cancel)?;
    Rule::Type.require(admission.sections.reload, "patch evidence")?;
    VerifiedCompactProgram::assemble(program, admission, storage, cancel)
}

impl VerifiedCompactProgram {
    /// Verify the complete product, its supported instructions, and its reload
    /// evidence. Returns an error for invalid or unsupported products, exhausted
    /// verification limits, or cancellation.
    pub fn new(program: CompactProgram, cancel: &CancellationToken) -> Result<Self, VerifyError> {
        Self::with_jobs(program, NonZeroUsize::MIN, cancel)
    }

    /// Verify independent bodies in parallel after closing their shared directory.
    /// The first error is always chosen in program order.
    pub fn with_jobs(
        program: CompactProgram,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let _stage = observe::span("compact.verify");
        observe::count("compact.verify_slots", program.functions.len());
        let stage = observe::span("compact.catalog");
        let catalog = catalog::verify_product(&program, None, cancel)?;
        drop(stage);
        let admission = Admission::collect(catalog, None, jobs, cancel)?;
        let _stage = observe::span("compact.seal");
        Self::assemble(program, admission, StorageLayouts::default(), cancel)
    }

    fn assemble(
        mut program: CompactProgram,
        admission: Admission,
        storage: StorageLayouts,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let Admission {
            layout_definitions,
            vtable_abis,
            mut closures,
            mut bodies,
            diagnostics,
            sections,
        } = admission;
        diagnostics.strip(&mut program, cancel)?;
        if !sections.reflection {
            program.reflection = None;
        }
        if !sections.reload {
            program.reload = None;
        }
        let lookup = |ty: &Ty| program.layout_definition(*layout_definitions.get(ty)?);
        host_free::bind(
            &program.functions,
            &mut closures,
            &mut bodies,
            lookup,
            cancel,
        )?;
        let mut relocates = allocate(program.functions.len(), "relocation flags")?;
        let mut starts = allocate(program.functions.len(), "instruction maps")?;
        let mut decoded = Vec::with_capacity(program.functions.len());
        let mut known_receivers = Vec::new();
        let mut length_bindings = Vec::new();
        let mut flow = Vec::with_capacity(program.functions.len());
        let mut owners = Vec::with_capacity(program.functions.len());
        let mut park_liveness = Vec::with_capacity(program.functions.len());
        let mut self_tail_calls = Vec::with_capacity(program.functions.len());
        for (index, verified) in bodies.into_iter().enumerate() {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            known_receivers.extend(verified.calls);
            length_bindings.extend(
                verified
                    .length_bindings
                    .into_iter()
                    .map(|pc| (index as u32, pc)),
            );
            flow.push(verified.flow);
            relocates.push(verified.relocates);
            starts.push(verified.starts);
            decoded.push(verified.decoded);
            owners.push(ModuleRef::new(verified.owner));
            park_liveness.push(verified.park_liveness);
            self_tail_calls.push(verified.self_tail_calls);
        }
        let definitions = program.modules.iter().flat_map(|m| &m.layouts);
        let enumerations = definitions.clone().filter_map(Layout::enumeration);
        let products = definitions
            .filter_map(Layout::structure)
            .filter(|s| s.is_value);
        let mut applications = Applications::derive(
            products
                .map(StructLayout::application)
                .chain(enumerations.clone().map(EnumLayout::application)),
            |ty| lookup(ty)?.structure(),
            |ty| lookup(ty)?.enumeration(),
            program.functions.iter().flat_map(|body| {
                body.refs
                    .iter()
                    .map(SlotType::semantic_type)
                    .chain([&body.signature.result])
            }),
            cancel,
        )
        .map_err(|_| VerifyError::Cancelled)?;
        let storage_layouts = storage
            .with_enums(enumerations, cancel)
            .and_then(|layouts| layouts.with_products(&applications, cancel))
            .map_err(|_| VerifyError::Cancelled)?;

        let layouts = ModuleLayout::derive(
            &program,
            &layout_definitions,
            &mut applications,
            &storage_layouts,
            cancel,
        )
        .map_err(|_| VerifyError::Cancelled)?;
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        Ok(Self {
            diagnostics_preserved: diagnostics == Diagnostics::Complete,
            editable_homes: HashMap::new(),
            lazy_diagnostics: None,
            iterations: HashMap::new(),
            groups: HashMap::new(),
            native_inputs: HashMap::new(),
            frames: HashMap::new(),
            applications: Arc::new(applications),
            storage_layouts,
            layouts,
            layout_definitions,
            enum_storage: HashMap::new(),
            program,
            decoded,
            starts,
            relocates,
            known_receivers,
            length_bindings,
            flow,
            owners,
            vtable_abis,
            closures,
            park_liveness,
            self_tail_calls,
        })
    }

    pub(crate) fn attach_debug(
        &mut self,
        debug: DebugSection,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        match debug {
            DebugSection::Complete => return Ok(()),
            DebugSection::Discarded => (),
            DebugSection::Deferred(input) => {
                self.lazy_diagnostics = Some(Arc::new(LazyDiagnostics::new(self, input, cancel)?));
            }
        }
        self.diagnostics_preserved = false;
        Ok(())
    }

    /// Execution-only diagnostic attachment, if supplied by this image.
    pub fn lazy_diagnostics(&self) -> Option<&LazyDiagnostics> {
        self.lazy_diagnostics.as_deref()
    }

    /// Whether the admitted graph kept all supplied origins and local watches.
    /// Materializing trap origins never restores the missing Watch information.
    pub fn diagnostics_preserved(&self) -> bool {
        self.diagnostics_preserved
    }

    /// Authorize dedicated mutable debugger homes in a fresh compiler result.
    ///
    /// This is an explicit **host grant**, not verification of producer identity.
    /// Only a trusted compiler that just emitted this exact program may attest
    /// that every mutable Watch denotes its writable source binding's dedicated
    /// slot (or shared Cell payload), with the exact type and visibility interval.
    /// Never call for decoded, cached, rewritten or otherwise independent input.
    /// F6 alone cannot establish these facts. Linking and live access may impose
    /// further restrictions; this does not authorize writing a running frame.
    pub fn authorize_dedicated_debug_homes(
        mut self,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        if self.diagnostics_preserved {
            for (index, body) in self.program.functions.iter().enumerate() {
                cancel.check().map_err(|_| VerifyError::Cancelled)?;
                let homes = editable_homes(body, self.closures[index].as_ref(), cancel)?;
                if !homes.is_empty() {
                    self.editable_homes
                        .try_reserve(1)
                        .map_err(|_| VerifyError::Limit("debug home directory"))?;
                    self.editable_homes.insert(FunctionRef::new(index), homes);
                }
            }
        }
        Ok(self)
    }

    /// Array and Buffer layouts for this exact verified product.
    pub fn storage_layouts(&self) -> &StorageLayouts {
        &self.storage_layouts
    }

    /// Each original declaration owns exactly one execution body.
    pub fn body_count(&self) -> usize {
        self.flow.len()
    }

    pub(crate) fn flow(&self, id: FunctionRef) -> &flow::VerifiedFlow {
        self.native_inputs
            .get(&id)
            .map_or(&self.flow[id.index()], |input| &input.flow)
    }

    pub(crate) fn groups(&self, id: FunctionRef) -> Option<&groups::Groups> {
        self.groups.get(&id)
    }

    pub(crate) fn iteration(&self, id: FunctionRef) -> Option<&Iteration> {
        self.native_inputs
            .get(&id)
            .and_then(|input| input.iteration.as_ref())
            .or_else(|| self.iterations.get(&id))
    }

    pub(crate) fn binds_length(&self, id: FunctionRef, pc: u32) -> bool {
        self.length_bindings
            .binary_search(&(id.index() as u32, pc))
            .is_ok()
    }

    pub(crate) fn layout(&self, module: ModuleRef) -> &ModuleLayout {
        &self.layouts[module.index()]
    }

    /// Resolve installed storage and proved iteration methods before projecting
    /// native code and live roots. The installer supplies its admitted Buffer
    /// provider and only those single-range iterator entries whose complete
    /// direct pull and complete dependency chains match the official image.
    /// For native projection, `named` additionally identifies
    /// wire bodies accessible through earlier named Script function
    /// values. These keep their declared external calling convention.
    /// The borrow cannot return an owned seal with
    /// these installation-specific choices to an artifact writer or a new link.
    pub fn prepare_for_link<T, E: From<Cancelled>>(
        mut self,
        has_buffer: bool,
        iterators: &HashMap<FunctionRef, FunctionRef>,
        group_values: bool,
        named: &HashSet<FunctionRef>,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&Self) -> Result<T, E>,
    ) -> Result<(VerifiedCompactParts, T), E> {
        self.enum_storage = ModuleLayout::bind_enum_storage(
            &mut self.layouts,
            &self.program,
            &self.layout_definitions,
            &self.storage_layouts,
            has_buffer,
            cancel,
        )?;
        if !iterators.is_empty() {
            for (index, body) in self.program.functions.iter().enumerate() {
                cancel.check()?;
                if let Some(plan) = iteration::bind(
                    body,
                    &mut self.flow[index],
                    &self.decoded[index],
                    iterators,
                    cancel,
                )? {
                    self.iterations.insert(FunctionRef::new(index), plan);
                }
            }
        }
        if group_values {
            groups::bind(&mut self, named, has_buffer, cancel)?;
        }
        // VM homes use the post-iteration flow. Group binding keeps its
        // expanded native coordinates separate in native_inputs.
        self.frames = frame::prepare(&self, cancel)?;
        let prepared = prepare(&self)?;
        Ok((self.into_parts(), prepared))
    }

    /// Consume the seal and transfer its executable and derived tables to a linker.
    pub fn into_parts(self) -> VerifiedCompactParts {
        VerifiedCompactParts {
            program: self.program,
            editable_homes: self.editable_homes,
            lazy_diagnostics: self.lazy_diagnostics,
            iterations: self.iterations,
            groups: self.groups,
            frames: self.frames,
            storage_layouts: self.storage_layouts,
            layouts: self.layouts,
            layout_definitions: self.layout_definitions,
            enum_storage: self.enum_storage,
            decoded: self.decoded,
            starts: self.starts,
            known_receivers: self.known_receivers,
            owners: self.owners,
            vtable_abis: self.vtable_abis,
            closures: self.closures,
            park_liveness: self.park_liveness,
            self_tail_calls: self.self_tail_calls,
        }
    }

    /// Independently proved call receivers in function and instruction order.
    pub fn known_receivers(&self) -> &[KnownReceiver] {
        &self.known_receivers
    }

    /// Resolve the owning module of a program-wide function ID.
    pub fn owner_module(&self, function: FunctionRef) -> Option<ModuleRef> {
        self.owners.get(function.index()).copied()
    }

    /// The exact, unmodifiable product that was admitted.
    pub fn program(&self) -> &CompactProgram {
        &self.program
    }

    /// Read a body by its program-wide function ID.
    pub fn function(&self, function: FunctionRef) -> Option<&CompactFunction> {
        self.program.functions.get(function.index())
    }

    pub(crate) fn native_instructions(
        &self,
        function: FunctionRef,
    ) -> Option<&[DecodedInstruction]> {
        self.native_inputs
            .get(&function)
            .map(|input| input.decoded.as_slice())
            .or_else(|| self.instructions(function))
    }

    /// Only bodies naming script functions have word operands to translate.
    /// Keep the flag until link and drop it with the other verification scratch.
    pub(crate) fn relocation_candidates(&self, id: FunctionRef) -> &[DecodedInstruction] {
        if self.relocates[id.index()] {
            &self.decoded[id.index()]
        } else {
            &[]
        }
    }

    /// Instructions in word-PC order, excluding prefix and extension words.
    pub fn instructions(&self, function: FunctionRef) -> Option<&[DecodedInstruction]> {
        self.decoded.get(function.index()).map(Vec::as_slice)
    }

    /// Derived candidates in increasing word-PC order. No hint is serialized,
    /// and `CallDirect` and its following return are unchanged. Frame reuse
    /// still requires the selected target to be this exact executing body, with
    /// no observer, active host reentry, or incompatible frame cleanup.
    pub fn self_tail_calls(&self, function: FunctionRef) -> Option<&[SelfTailCall]> {
        self.self_tail_calls
            .get(function.index())
            .map(AsRef::as_ref)
    }

    /// Look up the taken-poll origin by the logical start PC of a verified
    /// `ForLoop`. Report overflow at the ordinary start origin instead.
    /// Returns `None` for any other instruction or an unknown start PC.
    pub fn for_loop_back_edge_origin(
        &self,
        function: FunctionRef,
        start_pc: usize,
    ) -> Option<&Origin> {
        let code = self.instructions(function)?;
        let index = code
            .binary_search_by_key(&start_pc, |instruction| instruction.start_pc)
            .ok()?;
        let pc = code[index].for_loop_back_edge_origin_pc()? as u32;
        let origins = &self.function(function)?.debug.origins;
        let index = origins.binary_search_by_key(&pc, |entry| entry.pc).ok()?;
        Some(&origins[index].origin)
    }

    /// Resolve a `Switch` table in its executing function. Case and default
    /// offsets are relative to the `Switch` instruction's start PC.
    pub fn switch_table(&self, function: FunctionRef, index: u32) -> Option<&SwitchTable> {
        self.function(function)?.switches.get(index as usize)
    }

    /// Return the lexical capture layout of a generated closure, async block,
    /// or async closure resume, even when its prefix is empty.
    pub fn closure_entry(&self, function: FunctionRef) -> Option<&ClosureEntry> {
        self.closures.get(function.index())?.as_ref()
    }

    /// Resolve UTF-8 literal text from the executing function's owning module.
    pub fn string_literal(&self, function: FunctionRef, index: u32) -> Option<&str> {
        let owner = self.owner_module(function)?.index();
        self.program.modules[owner]
            .constants
            .get(index as usize)?
            .string()
    }

    /// Resolve a struct layout index in the module owning `function`.
    /// Indices are local to that module, not the nominal type's declaring module.
    /// Both field reads and writes index `fields` in declaration order.
    pub fn struct_layout(&self, function: FunctionRef, layout: u32) -> Option<&StructLayout> {
        let owner = self.owner_module(function)?.index();
        let ty = self.program.modules[owner]
            .structures
            .get(layout as usize)?;
        self.layout_definition(ty)?.structure()
    }

    /// Resolve an enum layout index in the module owning `function`.
    /// Variant and payload indices address the returned layout's declaration order.
    pub fn enum_layout(&self, function: FunctionRef, layout: u32) -> Option<&EnumLayout> {
        let owner = self.owner_module(function)?.index();
        let ty = self.program.modules[owner]
            .enumerations
            .get(layout as usize)?;
        self.layout_definition(ty)?.enumeration()
    }

    /// Retrieve the unique admitted layout for this closed nominal type.
    pub fn layout_definition(&self, ty: &Ty) -> Option<&Layout> {
        self.program
            .layout_definition(*self.layout_definitions.get(ty)?)
    }

    /// Resolve a static operand in the module owning `function`.
    /// The initializer is a program-wide body ID, not an ordinary call target.
    pub fn static_descriptor(&self, function: FunctionRef, index: u32) -> Option<&Static> {
        let owner = self.owner_module(function)?.index();
        self.program.modules[owner].statics.get(index as usize)
    }

    /// Resolve a verified native import in the module owning `function`.
    /// Ordinary calls and reserved Result transfers admit distinct import kinds.
    pub fn native_import(&self, function: FunctionRef, index: u32) -> Option<&Native> {
        let owner = self.owner_module(function)?.index();
        self.program.modules[owner]
            .native_imports
            .get(index as usize)
    }

    pub(crate) fn supplier(&self, function: FunctionRef, index: u32) -> Option<Supplier<'_>> {
        let owner = self.owner_module(function)?;
        let index = index as usize;
        let abi = self.vtable_abis[owner.index()].get(index)?;
        let (owner, index) = abi.supplier.unwrap_or((owner, index));
        Some(Supplier {
            program: self,
            owner,
            index,
            abi: &self.vtable_abis[owner.index()][index],
        })
    }

    /// Resolve a local MakeInterface operand to the actual supplier definition.
    pub fn interface_vtable(&self, function: FunctionRef, index: u32) -> Option<&Table> {
        self.supplier(function, index)?.table(0)
    }

    /// Closed table ABI including resolved aliases and parent positions.
    pub fn tables(&self, module: ModuleRef) -> Option<&[VerifiedVTableAbi]> {
        self.vtable_abis.get(module.index()).map(Vec::as_slice)
    }

    /// Resolve the checked contract addressed by a `CallInterface` operand.
    /// The index is local to the executing function, not the module or vtable.
    pub fn interface_call(&self, function: FunctionRef, index: u32) -> Option<&Call> {
        self.function(function)?.interface_calls.get(index as usize)
    }

    /// One mask per `Await` in PC order. Unreachable awaits have empty live sets.
    /// Returns an empty slice for bodies without awaits and `None` for unknown IDs.
    pub fn park_liveness(&self, function: FunctionRef) -> Option<&[ParkLiveness]> {
        self.park_liveness.get(function.index()).map(Box::as_ref)
    }
}

/// Admission already proved reachability, initialization, bounds and instruction
/// boundaries throughout each interval. An index binds the grant to that exact
/// record, not to all uses of the slot or all bindings of the same name.
fn editable_homes(
    body: &CompactFunction,
    closure: Option<&ClosureEntry>,
    cancel: &CancellationToken,
) -> Result<Box<[usize]>, VerifyError> {
    let locals = &body.debug.locals;
    if locals.is_empty() {
        return Ok(Box::default());
    }
    let (refs, scalars) = body.param_counts();
    let (captured_refs, captured_scalars) = closure.map_or((0, 0), ClosureEntry::capture_counts);
    let mut eligible = allocate(locals.len(), "debug home eligibility")?;
    let mut order = allocate(locals.len(), "debug home order")?;
    for (index, local) in locals.iter().enumerate() {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        let (bank, captures, params) = match local.bank {
            SlotBank::Ref => (&body.refs, captured_refs, refs),
            SlotBank::Scalar => (&body.scalars, captured_scalars, scalars),
        };
        let slot = usize::from(local.slot);
        let storage = &bank[slot];
        let dedicated = match local.kind {
            LocalKind::Capture => slot < captures && matches!(storage, SlotType::Cell(_)),
            LocalKind::Parameter => (captures..captures + params).contains(&slot),
            LocalKind::Local => slot >= captures + params,
        };
        let supported = match storage.semantic_type().kind() {
            TyKind::Builtin(ty) => !matches!(ty, BuiltinType::Unit | BuiltinType::Never),
            TyKind::Struct(_) | TyKind::Array(_) => true,
            _ => false,
        };
        eligible.push(local.mutable && !local.name.is_empty() && dedicated && supported);
        order.push(index);
    }
    // A dedicated slot can reappear after shadowing, never under another
    // declaration. Reject conflicting aliases even across disjoint intervals.
    let home = |i: usize| (locals[i].bank == SlotBank::Ref, locals[i].slot);
    order.sort_unstable_by_key(|&i| home(i));
    for group in order.chunk_by(|&a, &b| home(a) == home(b)) {
        let first = &locals[group[0]];
        let mut conflict = false;
        for &i in group {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            let other = &locals[i];
            conflict |= other.name != first.name
                || other.kind != first.kind
                || other.depth != first.depth
                || other.mutable != first.mutable;
        }
        if conflict {
            for &i in group {
                eligible[i] = false;
            }
        }
    }
    // In start order the furthest end detects every overlapping record, even
    // when one long interval contains several shorter, disjoint intervals.
    order.sort_unstable_by_key(|&i| (&locals[i].name, locals[i].pcs.start));
    let mut furthest = order[0];
    for &i in &order[1..] {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        let prior = &locals[furthest];
        let current = &locals[i];
        if current.name == prior.name && current.pcs.start < prior.pcs.end {
            eligible[i] = false;
            eligible[furthest] = false;
            if current.pcs.end <= prior.pcs.end {
                continue;
            }
        }
        furthest = i;
    }
    order.retain(|&i| eligible[i]);
    Ok(order.into_boxed_slice())
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    work: usize,
}

impl<'a> Budget<'a> {
    // Keep amplified work proportional to this body's actual input. In
    // particular, repeated joins, very wide windows and reused Switch case
    // lists can otherwise cause much more work than a single stream scan.
    fn for_body(body: &CompactFunction, cancel: &'a CancellationToken) -> Self {
        let owned = body.switches.iter().fold(
            body.words
                .len()
                .saturating_add(body.signature.params.len())
                .saturating_add(body.refs.len())
                .saturating_add(body.scalars.len())
                .saturating_add(body.interface_calls.len())
                .saturating_add(1),
            |owned, table| owned.saturating_add(table.cases.len()).saturating_add(1),
        );
        Self {
            cancel,
            work: 64_usize.saturating_mul(owned).saturating_add(32_768),
        }
    }

    fn for_watches(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            work: 32 * 1024 * 1024,
        }
    }

    fn check(&self) -> Result<(), VerifyError> {
        self.cancel.check().map_err(|_| VerifyError::Cancelled)
    }

    fn work(&mut self, count: usize) -> Result<(), VerifyError> {
        self.check()?;
        charge(&mut self.work, count, "instruction verification work")
    }
}

fn allocate<T>(count: usize, resource: &'static str) -> Result<Vec<T>, VerifyError> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| VerifyError::Limit(resource))?;
    Ok(values)
}

fn charge(remaining: &mut usize, count: usize, limit: &'static str) -> Result<(), VerifyError> {
    *remaining = remaining
        .checked_sub(count)
        .ok_or(VerifyError::Limit(limit))?;
    Ok(())
}
