//! Independent admission for compact executable products.

pub(super) mod closures;
pub mod effects;
pub(crate) mod flow;
pub mod groups;
pub mod inline;
pub mod iteration;
pub mod layout;
mod lifetimes;
mod liveness;
pub(crate) mod operands;
mod origins;
mod product;
mod receiver;
pub(crate) mod roots;
mod structure;
mod tail;

#[cfg(test)]
mod tests;

use self::{
    iteration::Iteration, layout::ModuleLayout, product::Product, structure::verify_function,
};
use crate::{
    catalog, evidence,
    program::{
        CompactFunction, CompactModule, CompactProgram, CompactVTable, ModuleRef, Origin,
        SwitchTable,
    },
    wire::archive::IntrinsicChecks,
    word::DecodedInstruction,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::SlotType,
    call_contracts::interface::InterfaceCallContract,
    declarations::{
        NativeDeclaration,
        host::{HostFunctionEffects, HostPassingStyle},
    },
    decode_limits::MAX_INSTRUCTIONS,
    exec_types::{InterfaceTable, PublicItem},
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout, logical::Applications, storage::PackedEnums},
    native_import::NativeImport,
    statics::StaticDescriptor,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Arc,
};
use thiserror::Error;

/// A synchronous Host call admits direct Host handles and scalars as parameters,
/// with payload loans only for direct handles.
/// Tuple results are admitted only for allocating Host adapters. Both Compact
/// admission and the Rust installer check this executable subset.
#[doc(hidden)]
pub fn host_handle_call(native: &NativeDeclaration) -> bool {
    let function = &native.function;
    let signature = &function.signature;
    let Some(policy) = &function.host_policy else {
        return false;
    };
    let mut has_host = false;
    signature.generic_params.is_empty()
        && signature.bounds.is_empty()
        && function.method_policy.receiver_access.is_none()
        && native.callable_requirements.is_empty()
        && native.concrete_result.is_none()
        && policy.passing.len() == signature.params.len()
        && policy
            .passing
            .iter()
            .zip(&signature.params)
            .all(|(style, param)| match style {
                HostPassingStyle::Owned => true,
                HostPassingStyle::SharedBorrow => matches!(param.ty.kind(), TyKind::Host(_)),
                HostPassingStyle::UniqueBorrow => {
                    matches!(param.ty.kind(), TyKind::Host(_))
                        && policy.effects.may_mutate_host_state
                }
            })
        && matches!(
            policy.effects,
            HostFunctionEffects {
                may_read_immutable_configuration: false,
                may_suspend: false,
                ..
            }
        )
        && signature
            .params
            .iter()
            .all(|param| host_carrier(&param.ty, false, &mut has_host))
        && host_carrier(
            &signature.return_type,
            policy.effects.may_allocate,
            &mut has_host,
        )
        && has_host
}

fn host_carrier(ty: &Ty, tuples: bool, has_host: &mut bool) -> bool {
    match ty.kind() {
        TyKind::Host(_) => {
            *has_host = true;
            true
        }
        TyKind::Builtin(kind) => !matches!(kind, BuiltinType::Never | BuiltinType::String),
        TyKind::Tuple(fields) if tuples => fields
            .iter()
            .all(|field| host_carrier(field, tuples, has_host)),
        _ => false,
    }
}

/// Reference-local liveness while a verified `Await` is pending.
#[derive(Debug, PartialEq, Eq)]
pub struct ParkLiveness {
    /// Function-relative word PC of the instruction start (including a `Wide` prefix).
    pub pc: u32,
    /// Original decoded operation in this function. Its input identifies
    /// the awaitable. Its write, if any, defines the successful resume value.
    pub ordinal: u32,
    ref_words: usize,
    masks: Box<[u64]>,
}

impl ParkLiveness {
    /// Bit `slot % 64` of word `slot / 64` identifies a program-live reference local.
    /// Excludes the overwritten result and the independently rooted awaitable
    /// unless the continuation itself needs that operand.
    pub fn ref_mask(&self) -> &[u64] {
        &self.masks[..self.ref_words]
    }

    /// Reference locals needed only by the debugger, with the same bit layout as
    /// `ref_mask`. Includes pre-operation watches and watches reachable on resume.
    /// These bits are disjoint from `ref_mask` and are not required for execution.
    /// An empty mask means there are no watched reference locals in the body.
    pub fn watch_mask(&self) -> &[u64] {
        &self.masks[self.ref_words..]
    }
}

/// A compact product failed admission. No partial verification seal is returned.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    #[error("invalid compact product: {0}")]
    InvalidProduct(&'static str),
    #[error("compact verification limit exceeded: {0}")]
    Limit(&'static str),
    #[error("compact verification cancelled")]
    Cancelled,
}

/// A generated body's verified lexical capture prefix.
#[derive(Debug)]
pub struct ClosureEntry {
    entry_pc: usize,
    refs: usize,
    scalars: usize,
    captures: Box<[SlotType]>,
}

impl ClosureEntry {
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

/// Private facts keyed by the verified body and exact operation PC.
/// No fact permits skipping an observed operation or assuming immutable contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReferenceFact {
    /// The only read is an adjacent outgoing move. Elision also needs
    /// a single unsplit block and an admitted getter.
    Outgoing,
    /// A single fixed-array constructor with direct indexed uses.
    Array,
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
    program: CompactProgram,
    iterations: HashMap<FunctionRef, Iteration>,
    groups: HashMap<FunctionRef, groups::Groups>,
    native_inputs: HashMap<FunctionRef, NativeInput>,
    pub(crate) applications: Arc<Applications>,
    pub(crate) packed_enums: PackedEnums,
    layouts: Vec<ModuleLayout>,
    decoded: Vec<Vec<DecodedInstruction>>,
    known_receivers: Vec<KnownReceiver>,
    field_reuses: Vec<effects::FieldReuse>,
    reference_facts: Vec<(u32, u32, ReferenceFact)>,
    flow: Vec<flow::VerifiedFlow>,
    owners: Vec<ModuleRef>,
    vtable_abis: Vec<Vec<VerifiedVTableAbi>>,
    closures: Vec<Option<ClosureEntry>>,
    park_liveness: Vec<Box<[ParkLiveness]>>,
    inline_targets: Vec<Option<inline::InlineTarget>>,
    self_tail_calls: Vec<Box<[SelfTailCall]>>,
}

/// Owned executable and admission facts, extracted without cloning.
/// The derived tables describe only the unchanged `program`. These editable
/// parts cannot be used to construct a verification seal.
#[derive(Debug)]
#[non_exhaustive]
pub struct VerifiedCompactParts {
    pub program: CompactProgram,
    /// Execution-only private iteration plans indexed by original body.
    pub iterations: HashMap<FunctionRef, Iteration>,
    /// Linked by-value homes and call windows, keyed by verified wire body.
    pub groups: HashMap<FunctionRef, groups::Groups>,
    /// Admitted element domains, retained by the owning code lease.
    pub packed_enums: PackedEnums,
    pub layouts: Vec<ModuleLayout>,
    /// Each entry is in word-PC order and indexed by program-wide `FunctionRef`.
    pub decoded: Vec<Vec<DecodedInstruction>>,
    /// Receiver sources in function and instruction order. No wire metadata.
    pub known_receivers: Vec<KnownReceiver>,
    /// Conditional scalar forwarding in function and decoded call order.
    pub field_reuses: Vec<effects::FieldReuse>,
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
    /// Exact-product substitutions, indexed by wire function.
    pub inline_targets: Vec<Option<inline::InlineTarget>>,
}

/// Exact, substituted types of one independently checked module-local vtable.
#[derive(Debug)]
pub struct VerifiedVTableAbi {
    /// For a foreign alias, the verified supplier module and physical table index.
    pub supplier: Option<(ModuleRef, usize)>,
    /// Index of the authored implementation template in the supplier's public items.
    pub declaration: usize,
    /// The closed concrete receiver.
    pub receiver: Ty,
    /// Supplier-local physical tables in verified applied ancestry order,
    /// excluding self. Foreign aliases use their supplier's sequence.
    pub ancestors: Box<[u32]>,
    /// The closed interface view, including associated outputs.
    pub interface: Ty,
}

/// Physical supplier of a checked box, including its local ancestry.
#[derive(Clone, Copy)]
pub(crate) struct Supplier<'a> {
    module: &'a CompactModule,
    index: usize,
    pub(crate) abi: &'a VerifiedVTableAbi,
}

impl<'a> Supplier<'a> {
    pub(crate) fn table(self, ancestor: u16) -> Option<&'a CompactVTable> {
        let index = match ancestor {
            0 => self.index,
            n => *self.abi.ancestors.get(usize::from(n) - 1)? as usize,
        };
        self.module.vtables.get(index)
    }
}

impl VerifiedCompactProgram {
    /// Verify the complete product, its supported instructions, and its reload
    /// evidence. Returns an error for invalid or unsupported products, exhausted
    /// verification limits, or cancellation.
    pub fn new(program: CompactProgram, cancel: &CancellationToken) -> Result<Self, VerifyError> {
        Self::verify(program, None, &IntrinsicChecks::default(), cancel)
    }

    /// Delivery retains a producer commitment instead of a second copy of the
    /// emitted instructions. Only a successful verification restores the seal.
    pub(crate) fn from_delivery(
        program: CompactProgram,
        evidence_digest: [u8; 32],
        checks: &IntrinsicChecks,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        Self::verify(program, Some(evidence_digest), checks, cancel)
    }

    fn verify(
        mut program: CompactProgram,
        evidence_digest: Option<[u8; 32]>,
        checks: &IntrinsicChecks,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        // The graph borrows the executable while reconciliation fills in the
        // omitted streams. Keep the evidence separately owned during admission.
        let mut evidence = mem::take(&mut program.update_evidence);
        let catalog::AdmittedCatalog {
            graph,
            proofs,
            vtables: vtable_abis,
        } = catalog::verify_product(&program, &evidence, checks, cancel)?;
        let closures = closures::collect(&program, cancel)?;
        let mut budget = Budget::new(cancel);
        let mut product = Product::new(graph, &closures, &vtable_abis, &budget)?;
        let mut decoded = Vec::with_capacity(program.functions.len());
        let mut known_receivers = Vec::new();
        let mut reference_facts = Vec::new();
        let mut flow = Vec::with_capacity(program.functions.len());
        let mut owners = Vec::with_capacity(program.functions.len());
        let mut park_liveness = Vec::with_capacity(program.functions.len());
        let mut self_tail_calls = Vec::with_capacity(program.functions.len());
        for index in 0..program.functions.len() {
            budget.check()?;
            let verified = verify_function(&mut product, index, &mut budget)?;
            known_receivers.extend(verified.calls);
            reference_facts.extend(
                verified
                    .reference_facts
                    .into_iter()
                    .map(|(pc, usage)| (index as u32, pc, usage)),
            );
            flow.push(verified.flow);
            decoded.push(verified.decoded);
            owners.push(ModuleRef::new(verified.owner));
            park_liveness.push(verified.park_liveness);
            self_tail_calls.push(verified.self_tail_calls);
        }
        evidence::verify_evidence(
            product.graph(),
            &proofs,
            &decoded,
            &closures,
            &mut evidence,
            evidence_digest,
            cancel,
        )?;
        let applications = Arc::new(
            Applications::derive(
                program.modules.iter().flat_map(|m| &m.enumerations),
                program.functions.iter().flat_map(|body| {
                    body.refs
                        .iter()
                        .map(SlotType::semantic_type)
                        .chain([&body.signature.result])
                }),
                cancel,
            )
            .map_err(|_| VerifyError::Cancelled)?,
        );
        let packed_enums = PackedEnums::derive(product.graph().definitions(), cancel)
            .map_err(|_| VerifyError::Cancelled)?;
        program.update_evidence = evidence;

        let layouts = program
            .modules
            .iter()
            .map(|m| ModuleLayout::derive(m, &applications, &packed_enums, cancel))
            .collect::<Result<_, _>>()
            .map_err(|_| VerifyError::Cancelled)?;
        let inline_targets = inline::derive(&program, &owners, &decoded, &closures, &flow, cancel)?;
        let field_reuses = effects::field_reuses(&flow, &decoded, cancel)?;
        budget.check()?;
        checks.commit();
        Ok(Self {
            inline_targets,
            iterations: HashMap::new(),
            groups: HashMap::new(),
            native_inputs: HashMap::new(),
            field_reuses,
            applications,
            packed_enums,
            layouts,
            program,
            decoded,
            known_receivers,
            reference_facts,
            flow,
            owners,
            vtable_abis,
            closures,
            park_liveness,
            self_tail_calls,
        })
    }

    /// Array and Buffer layouts for this exact verified product.
    pub fn packed_enums(&self) -> &PackedEnums {
        &self.packed_enums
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

    /// Whether native callback liveness can differ from the canonical map.
    pub fn has_native_placement(&self, id: FunctionRef) -> bool {
        self.groups.contains_key(&id)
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

    pub(crate) fn reused_scalar(&self, id: FunctionRef, read: usize) -> Option<u32> {
        let index = self
            .field_reuses
            .binary_search_by_key(&(id.index(), read), |site| {
                (site.function.index(), site.call as usize + 1)
            })
            .ok()?;
        let source = self.field_reuses[index].source;
        let extra = self.groups(id).map_or(0, |plan| {
            let prefix = plan
                .capture_at()
                .map_or(self.flow[id.index()].inputs[1], u32::from);
            if u32::from(source) >= prefix {
                plan.param_words()
            } else {
                0
            }
        });
        Some(u32::from(source) + u32::from(extra))
    }

    pub(crate) fn reference_fact(&self, id: FunctionRef, pc: u32) -> Option<ReferenceFact> {
        let i = self
            .reference_facts
            .binary_search_by_key(&(id.index() as u32, pc), |&(function, word, _)| {
                (function, word)
            })
            .ok()?;
        Some(self.reference_facts[i].2)
    }

    pub(crate) fn layout(&self, module: ModuleRef) -> &ModuleLayout {
        &self.layouts[module.index()]
    }

    /// Resolve installed storage and proved iteration methods before projecting
    /// native code and live roots. The installer supplies its admitted Buffer
    /// provider and only those single-range iterator entries whose complete
    /// dependency chain and Iterator.next slot match the official image.
    /// For native projection, `named` additionally identifies
    /// wire bodies accessible through earlier exported handles or function
    /// values. These keep their declared external calling convention.
    /// The borrow cannot return an owned seal with
    /// these installation-specific choices to an artifact writer or a new link.
    pub fn prepare_for_link<T, E: From<Cancelled>>(
        mut self,
        has_buffer: bool,
        iterators: &HashMap<FunctionRef, u32>,
        group_values: bool,
        named: &HashSet<FunctionRef>,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&Self) -> Result<T, E>,
    ) -> Result<(VerifiedCompactParts, T), E> {
        for module in &mut self.layouts {
            cancel.check()?;
            for plan in &mut module.enums {
                cancel.check()?;
                plan.bind(usize::BITS, has_buffer);
            }
        }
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
        let prepared = prepare(&self)?;
        Ok((self.into_parts(), prepared))
    }

    /// Consume the seal and transfer its executable and derived tables to a linker.
    pub fn into_parts(self) -> VerifiedCompactParts {
        VerifiedCompactParts {
            program: self.program,
            iterations: self.iterations,
            groups: self.groups,
            packed_enums: self.packed_enums,
            layouts: self.layouts,
            decoded: self.decoded,
            known_receivers: self.known_receivers,
            field_reuses: self.field_reuses,
            owners: self.owners,
            vtable_abis: self.vtable_abis,
            closures: self.closures,
            park_liveness: self.park_liveness,
            self_tail_calls: self.self_tail_calls,
            inline_targets: self.inline_targets,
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
        self.program.modules[owner].structures.get(layout as usize)
    }

    /// Resolve an enum layout index in the module owning `function`.
    /// Variant and payload indices address the returned layout's declaration order.
    pub fn enum_layout(&self, function: FunctionRef, layout: u32) -> Option<&EnumLayout> {
        let owner = self.owner_module(function)?.index();
        self.program.modules[owner]
            .enumerations
            .get(layout as usize)
    }

    /// Resolve a static operand in the module owning `function`.
    /// The initializer is a program-wide body ID, not an ordinary call target.
    pub fn static_descriptor(
        &self,
        function: FunctionRef,
        index: u32,
    ) -> Option<&StaticDescriptor<FunctionRef>> {
        let owner = self.owner_module(function)?.index();
        self.program.modules[owner].statics.get(index as usize)
    }

    /// Resolve a verified native import in the module owning `function`.
    /// Ordinary calls and reserved Result transfers admit distinct import kinds.
    pub fn native_import(&self, function: FunctionRef, index: u32) -> Option<&NativeImport> {
        let owner = self.owner_module(function)?.index();
        self.program.modules[owner]
            .native_imports
            .get(index as usize)
    }

    /// In module order. A foreign alias has no physical row of its own.
    pub(crate) fn suppliers(&self) -> impl Iterator<Item = Option<Supplier<'_>>> {
        self.program
            .modules
            .iter()
            .zip(&self.vtable_abis)
            .flat_map(|(module, abis)| {
                abis.iter().enumerate().map(move |(index, abi)| {
                    abi.supplier
                        .is_none()
                        .then_some(Supplier { module, index, abi })
                })
            })
    }

    pub(crate) fn supplier(&self, function: FunctionRef, index: u32) -> Option<Supplier<'_>> {
        let owner = self.owner_module(function)?;
        let index = index as usize;
        let abi = self.vtable_abis[owner.index()].get(index)?;
        let (owner, index) = abi.supplier.unwrap_or((owner, index));
        Some(Supplier {
            module: &self.program.modules[owner.index()],
            index,
            abi: &self.vtable_abis[owner.index()][index],
        })
    }

    /// Resolve a `MakeInterface` operand to its supplier's table and declaration.
    /// Use the application as stable witness identity, not the local index.
    pub fn interface_vtable(
        &self,
        function: FunctionRef,
        index: u32,
    ) -> Option<(&CompactVTable, &InterfaceTable)> {
        let supplier = self.supplier(function, index)?;
        let table = supplier.table(0)?;
        match &supplier.module.contract.public_items[supplier.abi.declaration] {
            PublicItem::InterfaceTable(abi) => Some((table, abi)),
            _ => unreachable!("verified interface table ABI"),
        }
    }

    /// Resolve the checked contract addressed by a `CallInterface` operand.
    /// The index is local to the executing function, not the module or vtable.
    pub fn interface_call(
        &self,
        function: FunctionRef,
        index: u32,
    ) -> Option<&InterfaceCallContract> {
        self.function(function)?.interface_calls.get(index as usize)
    }

    /// One mask per `Await` in PC order. Unreachable awaits have empty live sets.
    /// Returns an empty slice for bodies without awaits and `None` for unknown IDs.
    pub fn park_liveness(&self, function: FunctionRef) -> Option<&[ParkLiveness]> {
        self.park_liveness.get(function.index()).map(Box::as_ref)
    }
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    words: usize,
    work: usize,
    operands: usize,
    park_bytes: usize,
}

impl<'a> Budget<'a> {
    fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            words: MAX_INSTRUCTIONS,
            work: 32 * MAX_INSTRUCTIONS,
            operands: 2 * MAX_INSTRUCTIONS,
            park_bytes: 64 * 1024 * 1024,
        }
    }

    fn check(&self) -> Result<(), VerifyError> {
        self.cancel.check().map_err(|_| VerifyError::Cancelled)
    }

    fn words(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(&mut self.words, count, "total function words")
    }

    fn work(&mut self, count: usize) -> Result<(), VerifyError> {
        self.check()?;
        charge(&mut self.work, count, "instruction verification work")
    }

    fn operands(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(
            &mut self.operands,
            count,
            "expanded window arguments and switch edges",
        )
    }

    fn park_bytes(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(&mut self.park_bytes, count, "total park liveness memory")
    }
}

fn charge(remaining: &mut usize, count: usize, limit: &'static str) -> Result<(), VerifyError> {
    *remaining = remaining
        .checked_sub(count)
        .ok_or(VerifyError::Limit(limit))?;
    Ok(())
}

fn require(valid: bool, reason: &'static str) -> Result<(), VerifyError> {
    if valid {
        Ok(())
    } else {
        Err(VerifyError::InvalidProduct(reason))
    }
}
