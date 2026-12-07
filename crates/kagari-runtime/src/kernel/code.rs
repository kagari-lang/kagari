//! Private linking of verified KBC2 bodies into immutable execution images.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_bytecode::{
    compact::{
        program::{CompactProgram, Origin, PcOrigin, SlotBank, SlotType, TypedConstant},
        verify::{VerifiedCompactProgram, VerifyError},
        word::{
            CompactOp, Opcode, Operands,
            read::{Extension, InstructionWords, Lanes},
        },
    },
    instruction::ConstantOperand,
};
use kagari_exec::{
    decode_limits::MAX_FUNCTIONS, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
    source::manifest::SourceDocumentAnchor, statics::StaticDescriptor,
    updates::limits::UpdateError,
};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};
use thiserror::Error;

use self::{
    aggregate::{AggregateContracts, AggregateSite, ModuleAggregates},
    control::PreparedSwitch,
    interfaces::{InterfaceCall, InterfaceMethod, InterfaceModule, InterfaceTables},
    reload::{ReloadFacts, ReloadPlan},
    statics::StaticTable,
};
use super::heap::{
    GcError, GcSlot,
    strings::{Literal, StringLiteralPool},
};

pub(super) mod aggregate;
mod control;
mod interfaces;
mod reload;
mod statics;

#[cfg(test)]
pub(super) mod tests;

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

type FunctionSlots = HashMap<ConcreteFunctionIdentity, FunctionRef>;
type Constants = Arc<[LinkedConstant]>;

#[derive(Debug)]
enum LinkedConstant {
    Scalar(u64),
    String(Literal),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub(super) enum LinkError {
    #[error("compact linking cancelled")]
    Cancelled,

    #[error("compact candidate verification failed: {0}")]
    CandidateVerification(VerifyError),

    #[error("cannot establish compact declaration correspondence: {0}")]
    ReloadIdentity(DefinitionReferenceError),

    #[error("reload removed module {0}")]
    MissingModule(ModuleIdentity),

    #[error("reload removed or changed declaration {0:?}")]
    IncompatibleDeclaration(DefinitionId),

    #[error("compact reload cannot establish the indexed body of ambiguous local {0:?}")]
    AmbiguousLocal(DefinitionId),

    #[error("reload removed or changed public declarations of module {0}")]
    IncompatiblePublicContract(ModuleIdentity),

    #[error("reload did not preserve a public namespace, path contract, or entry")]
    IncompatibleExports,

    #[error("compact public namespace comparison limit exceeded")]
    ExportComparisonLimit,

    #[error("compact image identity or epoch space exhausted")]
    IdentityExhausted,

    #[error("reload root module does not match the base image")]
    DifferentRoot,

    #[error("reload removed the implementation for stable function slot {slot:?}")]
    MissingFunction { slot: FunctionRef },

    #[error("reload changed the signature of stable function slot {slot:?}")]
    IncompatibleSignature { slot: FunctionRef },

    #[error("reload removed or changed aggregate layout for {0:?}")]
    IncompatibleAggregateLayout(DefinitionId),

    #[error("conflicting compact layouts for {0:?}")]
    InconsistentAggregateLayout(DefinitionId),

    #[error("reload removed or changed static contract for {0:?}")]
    IncompatibleStatic(DefinitionId),

    #[error("compact lineage function slot limit exceeded")]
    FunctionSlotLimit,

    #[error("compact static slot limit exceeded")]
    StaticSlotLimit,

    #[error("cannot compare static initializer recipes: {0}")]
    InitializerEvidence(UpdateError),

    #[error("unable to link UTF-8 literal: {0}")]
    Literal(#[from] GcError),

    #[error("reload removed or changed the interface application at stable slot {slot}")]
    IncompatibleInterface { slot: u32 },

    #[error("compact lineage interface slot limit exceeded")]
    InterfaceSlotLimit,

    #[error("compact kernel does not support asynchronous body {function:?}")]
    UnsupportedAsync { function: FunctionRef },

    #[error("compact kernel does not support {opcode} in body {function:?} at word PC {pc}")]
    UnsupportedOpcode {
        function: FunctionRef,
        pc: usize,
        opcode: Opcode,
    },
}

impl From<DefinitionReferenceError> for LinkError {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            error => Self::ReloadIdentity(error),
        }
    }
}

/// A checked named binding holds a lineage-stable slot, not a raw authored
/// occurrence (which might identify a different implementation next epoch).
pub(super) struct NamedEntry {
    lineage_id: u64,
    slot: FunctionRef,
    introduced_in: u64,
    signature: Signature,
}

/// Every image owns its exact bodies and origin documents. A candidate names
/// its base by identity without keeping that base (or any earlier image) alive.
#[derive(Debug)]
pub(super) struct ProgramImage {
    image_id: u64,
    lineage_id: u64,
    epoch: u64,
    base_image_id: Option<u64>,
    root: ModuleIdentity,
    reload: ReloadFacts,
    slots: FunctionSlots,
    active_funcs: Box<[Option<PreparedFunc>]>,
    // Sibling candidates can assign the same new slot to unrelated functions.
    // Only inherited slots preserve the image identity that introduced them.
    slot_introductions: Box<[u64]>,
    aggregates: AggregateContracts,
    interfaces: InterfaceTables,
    statics: StaticTable,
    literals: StringLiteralPool,
    documents: Box<[SourceDocumentAnchor]>,
    entry: Option<FunctionRef>,
}

impl ProgramImage {
    /// Link an independent installation. Previously verified products cannot
    /// be attached to a running lineage through this entrypoint.
    pub(super) fn link(
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, LinkError> {
        Self::link_against(product, None, cancel)
    }

    /// Capture the exact preparation base before building and verifying a draft.
    /// This never changes the base, even if another candidate publishes while
    /// the builder runs. Only the coordinator can commit the linked result.
    pub(super) fn prepare_successor(
        &self,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&Self) -> Result<CompactProgram, LinkError>,
    ) -> Result<Arc<Self>, LinkError> {
        poll(cancel)?;
        let draft = prepare(self)?;
        let verified = VerifiedCompactProgram::new(draft, cancel).map_err(|error| match error {
            VerifyError::Cancelled => LinkError::Cancelled,
            error => LinkError::CandidateVerification(error),
        })?;
        Self::link_against(verified, Some(self), cancel)
    }

    fn link_against(
        product: VerifiedCompactProgram,
        previous: Option<&Self>,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, LinkError> {
        poll(cancel)?;
        let program = product.program();
        let root = program.modules[program.root.index()].identity.clone();
        if previous.is_some_and(|base| base.root != root) {
            return Err(LinkError::DifferentRoot);
        }
        let epoch = match previous {
            Some(base) => base
                .epoch
                .checked_add(1)
                .ok_or(LinkError::IdentityExhausted)?,
            None => 0,
        };
        let reload = ReloadFacts::capture(program, cancel)?;
        let correspondence = previous
            .map(|base| ReloadPlan::new(base, &reload, program, cancel))
            .transpose()?;
        let slots = SlotPlan::new(program, previous, correspondence.as_ref(), cancel)?;
        let statics = StaticTable::link(
            program,
            previous.map(|base| &base.statics),
            &slots.wire_to_stable,
            cancel,
        )?;
        let (interfaces, interface_modules) = InterfaceTables::link(
            &product,
            previous.map(|base| &base.interfaces),
            &slots.wire_to_stable,
            cancel,
        )?;
        let mut aggregates = AggregateContracts::default();
        let mut literals = previous
            .map(|base| base.literals.clone())
            .unwrap_or_default();
        let modules = link_modules(program, &mut aggregates, &mut literals, cancel)?;
        if let Some(base) = previous {
            aggregates.check_reload(&base.aggregates, cancel)?;
        }
        let mut active_funcs = Vec::with_capacity(slots.stable_to_wire.len());
        for (stable, &wire) in slots.stable_to_wire.iter().enumerate() {
            poll(cancel)?;
            let Some(wire) = wire else {
                let slot = FunctionRef::new(stable);
                if previous
                    .and_then(|base| base.function(slot))
                    .is_some_and(|body| body.closure_captures.is_none())
                {
                    return Err(LinkError::MissingFunction { slot });
                }
                active_funcs.push(None);
                continue;
            };
            let body = &program.functions[wire.index()];
            active_funcs.push(Some(PreparedFunc::link(
                &product,
                wire,
                &slots.wire_to_stable,
                &modules[body.identity.module()],
                &interface_modules[body.identity.module()],
                &statics,
                cancel,
            )?));
        }
        if let Some((base, plan)) = previous.zip(correspondence.as_ref()) {
            plan.check(&base.reload, &reload, &root, cancel)?;
        }
        let entry = program.exports.entry.as_ref().map(|declaration| {
            slots.by_identity[&ConcreteFunctionIdentity {
                declaration: declaration.clone(),
                arguments: Vec::new(),
                generated: None,
            }]
        });
        let mut documents = Vec::new();
        if let Some(manifest) = &program.update_evidence.source_manifest {
            documents.reserve(manifest.documents.len());
            for document in &manifest.documents {
                poll(cancel)?;
                documents.push(document.clone());
            }
        }
        poll(cancel)?;
        let image_id = NEXT_IMAGE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| LinkError::IdentityExhausted)?;
        let mut slot_introductions = previous
            .map(|base| base.slot_introductions.to_vec())
            .unwrap_or_default();
        slot_introductions.resize(active_funcs.len(), image_id);
        Ok(Arc::new(Self {
            image_id,
            lineage_id: previous.map_or(image_id, Self::lineage_id),
            epoch,
            base_image_id: previous.map(Self::image_id),
            root,
            reload,
            slots: slots.by_identity,
            active_funcs: active_funcs.into_boxed_slice(),
            slot_introductions: slot_introductions.into_boxed_slice(),
            aggregates,
            interfaces,
            statics,
            literals,
            documents: documents.into_boxed_slice(),
            entry,
        }))
    }

    pub(super) fn image_id(&self) -> u64 {
        self.image_id
    }

    pub(super) fn lineage_id(&self) -> u64 {
        self.lineage_id
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// At publication compare against the then-current image, not merely its
    /// epoch: two separately staged successors can have the same lineage/epoch.
    pub(super) fn is_successor_of(&self, base: &Self) -> bool {
        self.base_image_id == Some(base.image_id())
            && self.lineage_id() == base.lineage_id()
            && base.epoch().checked_add(1) == Some(self.epoch())
    }

    pub(super) fn function_ref(&self, identity: &ConcreteFunctionIdentity) -> Option<FunctionRef> {
        self.slots.get(identity).copied()
    }

    pub(super) fn bind_named(&self, identity: &ConcreteFunctionIdentity) -> Option<NamedEntry> {
        identity.named_declaration()?;
        let slot = self.function_ref(identity)?;
        let body = self.function(slot)?;
        Some(NamedEntry {
            lineage_id: self.lineage_id,
            slot,
            introduced_in: self.slot_introductions[slot.index()],
            signature: body.signature.clone(),
        })
    }

    pub(super) fn resolve_named(&self, entry: &NamedEntry) -> Option<FunctionRef> {
        if entry.lineage_id != self.lineage_id
            || self.slot_introductions.get(entry.slot.index()) != Some(&entry.introduced_in)
        {
            return None;
        }
        (self.function(entry.slot)?.signature == entry.signature).then_some(entry.slot)
    }

    /// Resolve a slot only after establishing image/lineage ownership. Use the
    /// retained image for the frame's body, the current image for ordinary calls.
    pub(super) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.active_funcs.get(slot.index())?.as_ref()
    }

    pub(super) fn interface_method(
        &self,
        application: u32,
        call: &InterfaceCall,
    ) -> Option<&InterfaceMethod> {
        self.interfaces.method(application, call)
    }

    pub(super) fn static_bindings(&self) -> &[StaticDescriptor<FunctionRef>] {
        &self.statics.bindings
    }

    pub(super) fn entry(&self) -> Option<FunctionRef> {
        self.entry
    }

    pub(super) fn source_document(&self, file: u32) -> Option<&SourceDocumentAnchor> {
        self.documents.get(file as usize)
    }
}

struct SlotPlan {
    by_identity: FunctionSlots,
    wire_to_stable: Vec<FunctionRef>,
    stable_to_wire: Vec<Option<FunctionRef>>,
}

impl SlotPlan {
    fn new(
        program: &CompactProgram,
        previous: Option<&ProgramImage>,
        correspondence: Option<&ReloadPlan>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let count = program.functions.len();
        let mut by_identity = HashMap::with_capacity(count);
        let mut wire_to_stable = Vec::with_capacity(count);
        let mut stable_to_wire = Vec::with_capacity(count);
        if let Some(base) = previous {
            stable_to_wire.resize(base.active_funcs.len(), None);
        }
        for (wire, body) in program.functions.iter().enumerate() {
            poll(cancel)?;
            let wire = FunctionRef::new(wire);
            let slot = if let Some(slot) = correspondence.and_then(|plan| plan.slot(wire)) {
                let base = previous.expect("an identity comparison has a base");
                let old = base.function(slot).expect("current stable slot");
                if stable_to_wire[slot.index()].is_some() {
                    return Err(DefinitionReferenceError::InvalidContract.into());
                }
                if old.closure_captures.is_none() && old.signature != body.signature {
                    return Err(LinkError::IncompatibleSignature { slot });
                }
                stable_to_wire[slot.index()] = Some(wire);
                slot
            } else {
                if stable_to_wire.len() == MAX_FUNCTIONS {
                    return Err(LinkError::FunctionSlotLimit);
                }
                let slot = FunctionRef::new(stable_to_wire.len());
                stable_to_wire.push(Some(wire));
                slot
            };
            by_identity.insert(body.identity.clone(), slot);
            wire_to_stable.push(slot);
        }
        Ok(Self {
            by_identity,
            wire_to_stable,
            stable_to_wire,
        })
    }
}

/// Per-image physical frame contract and linked executable body.
#[derive(Debug)]
pub(super) struct PreparedFunc {
    pub(super) total_refs: usize,
    pub(super) total_scalars: usize,
    pub(super) max_out_refs: usize,
    pub(super) max_out_scalars: usize,
    pub(super) ref_param_count: usize,
    pub(super) scalar_param_count: usize,
    /// Hidden ref/scalar prefixes, separate from the user signature. `Some`
    /// also distinguishes zero-capture generated bodies from named values.
    pub(super) closure_captures: Option<[usize; 2]>,
    pub(super) signature: Signature,
    pub(super) identity: Arc<ConcreteFunctionIdentity>,
    pub(super) entry_pc: u32,
    // Same word spans as the verified body, but linked aggregate and interface
    // creation extensions carry full image-local indices, not wire operands.
    words: Box<[CompactOp]>,
    aggregate_sites: Box<[AggregateSite]>,
    array_banks: Box<[Option<SlotBank>]>,
    closure_types: Box<[Option<Ty>]>,
    interface_calls: Box<[InterfaceCall]>,
    switches: Box<[PreparedSwitch]>,
    tail_calls: Box<[bool]>,
    constants: Constants,
    origins: Box<[PcOrigin]>,
}

impl PreparedFunc {
    fn link(
        product: &VerifiedCompactProgram,
        wire: FunctionRef,
        wire_to_stable: &[FunctionRef],
        module: &LinkModule,
        interfaces: &InterfaceModule<'_>,
        statics: &StaticTable,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let body = product.function(wire).expect("verified body slot");
        let decoded = product
            .instructions(wire)
            .expect("one stream per verified body");
        if body.is_async {
            return Err(LinkError::UnsupportedAsync { function: wire });
        }
        let closure = product.closure_entry(wire);
        let entry_pc = closure.map_or(0, |entry| entry.entry_pc());
        let mut words = body.words.clone();
        let mut aggregate_sites = Vec::new();
        let mut array_banks = Vec::new();
        let mut closure_types = Vec::new();
        let mut interface_calls = Vec::new();
        let mut interface_call_indices = HashMap::new();
        for instruction in decoded {
            poll(cancel)?;
            if instruction.start_pc < entry_pc {
                // The verifier treats CaptureRef/Scalar as a prefix declaration,
                // not executable code. The VM binds it at frame admission.
                continue;
            }
            if !supported(instruction.opcode) {
                return Err(LinkError::UnsupportedOpcode {
                    function: wire,
                    pc: instruction.start_pc,
                    opcode: instruction.opcode,
                });
            }
            // A relocated field is always in the last word, including ABx
            // static accesses whose optional Wide precedes the primary.
            let last = &mut words[instruction.next_pc - 1];
            match instruction.operands {
                Operands::CallDirect { target, .. } | Operands::MakeClosure { target, .. } => {
                    let target = u32::try_from(wire_to_stable[target as usize].index())
                        .map_err(|_| LinkError::FunctionSlotLimit)?;
                    *last = Extension(*last)
                        .replace_function_target(target)
                        .ok_or(LinkError::FunctionSlotLimit)?;
                }
                Operands::Index { index, .. }
                    if matches!(
                        instruction.opcode,
                        Opcode::LoadStaticScalar
                            | Opcode::LoadStaticRef
                            | Opcode::StoreStaticScalar
                            | Opcode::StoreStaticRef
                    ) =>
                {
                    let descriptor = product
                        .static_descriptor(wire, index)
                        .expect("verified static descriptor");
                    // Each installed supplier static has its own verified
                    // initializer body. No inherited slot can be left vacant.
                    let slot = u16::try_from(statics.slot(&descriptor.contract.declaration))
                        .map_err(|_| LinkError::StaticSlotLimit)?;
                    *last = Lanes::replace_bx(*last, slot);
                }
                Operands::CallClosure { receiver, .. } => {
                    if closure_types.is_empty() {
                        closure_types.resize(body.refs.len(), None);
                    }
                    let SlotType::Value(ty) = &body.refs[receiver as usize] else {
                        unreachable!("verified closure receiver");
                    };
                    closure_types[receiver as usize] = Some(ty.clone());
                }
                Operands::MakeInterface { table, .. } => {
                    *last = CompactOp(interfaces.vtables[table as usize]);
                }
                Operands::CallInterface {
                    receiver, contract, ..
                } => {
                    let linked = if let Some(&linked) = interface_call_indices.get(&contract) {
                        linked
                    } else {
                        let linked = u32::try_from(interface_calls.len())
                            .map_err(|_| LinkError::InterfaceSlotLimit)?;
                        interface_calls.push(
                            interfaces
                                .call(product, wire, contract, &body.refs, receiver, cancel)?,
                        );
                        interface_call_indices.insert(contract, linked);
                        linked
                    };
                    // At most one linked record per distinct 14-bit source ID.
                    *last = Extension(*last)
                        .replace_interface_contract(linked)
                        .ok_or(LinkError::InterfaceSlotLimit)?;
                }
                Operands::MakeArray { dst, .. } | Operands::Abc { a: dst, .. }
                    if matches!(instruction.opcode, Opcode::MakeArray | Opcode::ArrayRepeat) =>
                {
                    if array_banks.is_empty() {
                        array_banks.resize(body.refs.len(), None);
                    }
                    let element = product
                        .array_element_type(wire, dst)
                        .expect("verified array destination");
                    array_banks[dst as usize] = Some(SlotBank::for_value(element));
                }
                operands => {
                    if let Some(site) = module.aggregates.site(operands) {
                        let index = u32::try_from(aggregate_sites.len())
                            .expect("verified product bounds aggregate sites by its word count");
                        *last = CompactOp(index);
                        aggregate_sites.push(site);
                    }
                }
            }
        }
        let switches = body
            .switches
            .iter()
            .map(|table| PreparedSwitch::link(table, cancel))
            .collect::<Result<_, _>>()?;
        let candidates = product
            .self_tail_calls(wire)
            .expect("verified tail candidates");
        let mut tail_calls = Vec::new();
        if let Some(last) = candidates.last() {
            tail_calls.resize(last.call_pc + 1, false);
            for candidate in candidates {
                poll(cancel)?;
                tail_calls[candidate.call_pc] = true;
            }
        }
        let (ref_param_count, scalar_param_count) = body.param_counts();
        let mut origins = Vec::with_capacity(body.debug.origins.len());
        for origin in &body.debug.origins {
            poll(cancel)?;
            origins.push(origin.clone());
        }
        Ok(Self {
            total_refs: body.refs.len(),
            total_scalars: body.scalars.len(),
            max_out_refs: body.max_out_refs.into(),
            max_out_scalars: body.max_out_scalars.into(),
            ref_param_count,
            scalar_param_count,
            closure_captures: closure.map(|entry| {
                let (refs, scalars) = entry.capture_counts();
                [refs, scalars]
            }),
            signature: body.signature.clone(),
            identity: Arc::new(body.identity.clone()),
            entry_pc: u32::try_from(entry_pc).expect("verified compact entry word PC"),
            words: words.into_boxed_slice(),
            aggregate_sites: aggregate_sites.into_boxed_slice(),
            array_banks: array_banks.into_boxed_slice(),
            closure_types: closure_types.into_boxed_slice(),
            interface_calls: interface_calls.into_boxed_slice(),
            switches,
            tail_calls: tail_calls.into_boxed_slice(),
            constants: module.constants.clone(),
            origins: origins.into_boxed_slice(),
        })
    }

    /// Fetch at an already verified logical start, including its `Wide` if present.
    #[inline]
    pub(super) fn instruction(&self, pc: usize) -> InstructionWords {
        InstructionWords::at(&self.words, pc).expect("verified compact instruction framing")
    }

    #[cfg(test)]
    pub(super) fn packed_instructions(&self) -> impl Iterator<Item = InstructionWords> + '_ {
        let mut pc = self.entry_pc as usize;
        std::iter::from_fn(move || {
            if pc == self.words.len() {
                return None;
            }
            let instruction = self.instruction(pc);
            pc = instruction.next_pc;
            Some(instruction)
        })
    }

    /// Metadata for a linked aggregate construction, read, or write.
    pub(super) fn aggregate_site(&self, index: u32) -> AggregateSite {
        self.aggregate_sites[index as usize]
    }

    /// Element bank for the destination of verified array construction.
    pub(super) fn array_bank(&self, dst: u32) -> SlotBank {
        self.array_banks[dst as usize].expect("linked array destination")
    }

    pub(super) fn closure_type(&self, receiver: u32) -> &Ty {
        self.closure_types[receiver as usize]
            .as_ref()
            .expect("verified closure receiver type")
    }

    pub(super) fn interface_call(&self, contract: u32) -> &InterfaceCall {
        &self.interface_calls[contract as usize]
    }

    pub(super) fn switch_offset(&self, table: u32, selector: u64) -> i64 {
        self.switches[table as usize].offset(selector)
    }

    pub(super) fn is_self_tail_call(&self, pc: u32) -> bool {
        self.tail_calls.get(pc as usize).copied().unwrap_or(false)
    }

    /// Scalar bits in the function's owning module's constant table.
    pub(super) fn constant_bits(&self, index: u32) -> Option<u64> {
        match self.constants.get(index as usize)? {
            LinkedConstant::Scalar(bits) => Some(*bits),
            LinkedConstant::String(_) => None,
        }
    }

    /// The caller keeps the active image's literal leases while this slot is live.
    pub(super) fn literal_slot(&self, index: u32) -> GcSlot {
        let LinkedConstant::String(literal) = &self.constants[index as usize] else {
            unreachable!("verified string literal");
        };
        literal.slot()
    }

    pub(super) fn origin(&self, word_pc: usize) -> Option<&Origin> {
        let index = self
            .origins
            .binary_search_by_key(&word_pc, |entry| entry.pc as usize)
            .ok()?;
        Some(&self.origins[index].origin)
    }
}

fn supported(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::LoadImmI
            | Opcode::LoadConst
            | Opcode::LoadConstWide
            | Opcode::LoadString
            | Opcode::LoadStringWide
            | Opcode::MakeArray
            | Opcode::ArrayRepeat
            | Opcode::ArrayGetScalar
            | Opcode::ArrayGetRef
            | Opcode::ArraySetScalar
            | Opcode::ArraySetRef
            | Opcode::StringPartsJoin
            | Opcode::DisplayString
            | Opcode::StrConcatN
            | Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef
            | Opcode::MakeClosure
            | Opcode::CallClosure
            | Opcode::MakeInterface
            | Opcode::CallInterface
            | Opcode::MakeCellScalar
            | Opcode::MakeCellRef
            | Opcode::ReadCellScalar
            | Opcode::ReadCellRef
            | Opcode::WriteCellScalar
            | Opcode::WriteCellRef
            | Opcode::MoveRef
            | Opcode::MoveScalar
            | Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::AddI32
            | Opcode::SubI32
            | Opcode::MulI32
            | Opcode::AddI64
            | Opcode::SubI64
            | Opcode::EqI32
            | Opcode::LtI32
            | Opcode::LtI64
            | Opcode::AddI32Imm
            | Opcode::SubI32Imm
            | Opcode::MulI32Imm
            | Opcode::Jump
            | Opcode::JumpLong
            | Opcode::JumpBack
            | Opcode::JumpBackLong
            | Opcode::JumpIfTrue
            | Opcode::JumpIfTrueLong
            | Opcode::JumpIfFalse
            | Opcode::JumpIfFalseLong
            | Opcode::JumpIfLtI32
            | Opcode::JumpIfLtI32Imm
            | Opcode::ForLoopI32
            | Opcode::ForLoopI64
            | Opcode::Switch
            | Opcode::CallDirect
            | Opcode::MakeStruct
            | Opcode::MakeEnum
            | Opcode::MakeResultErr
            | Opcode::MakeErrResidual
            | Opcode::ForwardErrOrigin
            | Opcode::GetStructFieldRef
            | Opcode::GetStructFieldScalar
            | Opcode::SetStructFieldRef
            | Opcode::SetStructFieldScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::EnumTag
            | Opcode::TestEnumVariant
            | Opcode::ReturnUnit
            | Opcode::ReturnRef
            | Opcode::ReturnScalar
            | Opcode::Poll
            | Opcode::Trap
    )
}

struct LinkModule {
    constants: Constants,
    aggregates: ModuleAggregates,
}

fn link_modules<'a>(
    program: &'a CompactProgram,
    aggregates: &mut AggregateContracts,
    literals: &mut StringLiteralPool,
    cancel: &CancellationToken,
) -> Result<HashMap<&'a ModuleIdentity, LinkModule>, LinkError> {
    let mut modules = HashMap::with_capacity(program.modules.len());
    for module in &program.modules {
        poll(cancel)?;

        let mut constants = Vec::with_capacity(module.constants.len());
        for value in &module.constants {
            poll(cancel)?;
            let constant = match &value.value {
                ConstantOperand::Str(text) => LinkedConstant::String(literals.intern(text)?),
                _ => LinkedConstant::Scalar(scalar_bits(value).expect("verified scalar constant")),
            };
            constants.push(constant);
        }
        modules.insert(
            &module.identity,
            LinkModule {
                constants: Arc::from(constants),
                aggregates: aggregates.module(module, cancel)?,
            },
        );
    }
    Ok(modules)
}

fn scalar_bits(constant: &TypedConstant) -> Option<u64> {
    match (&constant.value, constant.ty) {
        (ConstantOperand::Unit, BuiltinType::Unit) => Some(0),
        (ConstantOperand::Bool(value), BuiltinType::Bool) => Some(u64::from(*value)),
        (ConstantOperand::Char(value), BuiltinType::Char) => Some(u64::from(u32::from(*value))),
        _ => constant.value.numeric_payload(constant.ty),
    }
}

fn poll(cancel: &CancellationToken) -> Result<(), LinkError> {
    cancel.check().map_err(|_| LinkError::Cancelled)
}
