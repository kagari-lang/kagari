//! Project verified word addresses into the selected body's execution order.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactFunction, SwitchTable},
    verify::{
        KnownReceiver, ParkLiveness, frame::Frame, iteration::Action, layout::StructStorage,
        positions::InstructionStarts,
    },
    word::{
        CompactOp, DecodedInstruction, MAX_FUNCTION_WORDS, Opcode, Operands,
        read::{Dispatch, InstructionWords, PreparedInstruction},
    },
};
use kagari_exec::{
    abi::representation::opaque_storage_reference,
    heap::ArrayKind,
    ids::FunctionRef,
    layout::storage::{ArrayStorage, StorageLayouts},
    numeric_exec::payload::operation::ScalarOperation,
    roots::{LocalRoots, Point},
};
use std::{collections::BTreeMap, mem::offset_of, sync::Arc};

use super::{
    BodyFacts, BodyIndex, BodyLink, ClosureTarget, ExecPc, LinkError, PreparedFunc,
    aggregate::{AggregateSite, NESTED_PAYLOAD},
    constants::{Constants, Selection},
    frame::FrameLayout,
    interfaces::InterfaceTables,
    numeric, poll,
};

/// Each verified ref local has one type. A fixed array uses its element
/// codec, a nested enum its child codec and the enclosing payload tag.
#[repr(C)]
#[derive(Debug)]
pub(super) struct StorageSite {
    local: u16,
    tag: u16,
    storage: ArrayStorage,
}

// MakeEnum shares its extension with ordinary aggregate indices. The
// verified function word bound leaves the high bit free for a storage ID.
const NESTED: u32 = 1 << 31;
// Array transfer indices are one-based and bounded by the u16 receiver bank.
// The result belongs to this read, not to the shared receiver's storage site.
const DISCARD_EMPTY: u32 = 1 << 31;
const _: () = {
    assert!(MAX_FUNCTION_WORDS < NESTED as usize);
    assert!(size_of::<StorageSite>() == 16);
    assert!(offset_of!(StorageSite, tag) == 2);
    assert!(offset_of!(StorageSite, storage) == 4);
};

#[derive(Default)]
pub(super) struct StorageSites(BTreeMap<u32, (u16, ArrayStorage)>);

impl StorageSites {
    pub(super) fn array(&mut self, local: u32, layout: impl FnOnce() -> ArrayStorage) {
        self.0.entry(local).or_insert_with(|| (0, layout()));
    }

    pub(super) fn aggregate(
        &mut self,
        operands: Operands,
        site: AggregateSite,
        sites: &mut Vec<AggregateSite>,
    ) -> CompactOp {
        // Ordinary reference fields occupy at most one slot per u16
        // ordinal. The high bit on Ref operations marks an inline span
        // until dispatch selection. Scalar offsets use all 32 bits.
        if matches!(site, AggregateSite::WideField { .. }) {
            return CompactOp(site.prepare(sites).0 | NESTED);
        }
        let AggregateSite::NestedEnum { tag, child } = site else {
            return site.prepare(sites);
        };
        let local = match operands {
            Operands::Construct { dst, .. } => dst,
            Operands::AggregateRead { receiver, .. } => receiver,
            _ => unreachable!("nested enum storage"),
        };
        self.0.insert(local, (tag, child.into()));
        CompactOp(NESTED)
    }

    pub(super) fn finish(self) -> Box<[StorageSite]> {
        self.0
            .into_iter()
            .filter(|(_, (_, storage))| *storage != ArrayStorage::plain(ArrayKind::Ref))
            .map(|(local, (tag, storage))| StorageSite {
                local: u16::try_from(local).expect("verified ref lane"),
                tag,
                storage,
            })
            .collect()
    }
}

impl StorageSite {
    fn index(sites: &[Self], local: u32) -> Option<usize> {
        sites
            .binary_search_by_key(&local, |s| u32::from(s.local))
            .ok()
    }

    /// One-based indices keep ordinary array accesses table-free. Nested
    /// accesses always have a site, even when the child is fieldless.
    fn bind(
        sites: &[Self],
        record: &mut PreparedInstruction,
        layouts: &StorageLayouts,
        roots: Option<&LocalRoots>,
        pc: u32,
    ) {
        let (local, mut flag) = match record.opcode() {
            Opcode::MakeEnum if record.extension().bits() == NESTED => (record.c(), NESTED),
            Opcode::GetEnumPayloadRef if record.flags_c() == NESTED_PAYLOAD => (record.a(), NESTED),
            Opcode::ArrayGetRef | Opcode::ArraySetRef => (record.a(), 0),
            _ => return,
        };
        if let Some(site) = Self::index(sites, local) {
            let dst = record.c() as usize;
            if record.opcode() == Opcode::ArrayGetRef
                && layouts
                    .product(sites[site].storage)
                    .is_some_and(|plan| plan.words() == 0)
                && let Some(roots) = roots
                && let Some(mask) = roots.masks(Point::after(pc)).nth(dst / 64)
                && mask & (1 << (dst % 64)) == 0
            {
                flag = DISCARD_EMPTY;
            }
            record.replace_action(
                record.dispatch,
                [record.a(), record.b(), record.c()],
                flag | (site as u32 + 1),
            );
        } else {
            assert_eq!(flag, 0, "missing nested storage");
        }
    }
}

#[inline]
fn aggregate_site(
    aggregates: &[AggregateSite],
    storage: &[StorageSite],
    index: u32,
) -> AggregateSite {
    if index & NESTED == 0 {
        return aggregates[index as usize].clone();
    }
    let site = &storage[((index & !NESTED) - 1) as usize];
    AggregateSite::NestedEnum {
        tag: site.tag,
        child: site.storage.packed().expect("linked nested child"),
    }
}

fn start(starts: &InstructionStarts, word: usize) -> ExecPc {
    ExecPc(
        starts
            .instruction(word)
            .expect("verified instruction start"),
    )
}

#[derive(Debug)]
pub(super) struct Projection {
    starts: InstructionStarts,
    records: Box<[PreparedInstruction]>,
    switches: Box<[PreparedSwitch]>,
    parks: Box<[ParkLiveness]>,
}

/// Bind dynamic receivers whose origin was proved by the verifier.
pub(super) fn select_calls(
    bodies: &mut [PreparedFunc],
    receivers: &[KnownReceiver],
    interfaces: &InterfaceTables,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    // A known receiver has a sole MakeClosure or MakeInterface writer.
    // Private cursors require a direct iterator-producing call instead.
    for site in receivers {
        poll(cancel)?;
        let caller = &mut bodies[site.function.index()];
        let pc = ExecPc(site.call);
        let op = *caller.record(pc);
        let constructor = *caller.record(ExecPc(site.constructor));
        match op.opcode() {
            Opcode::CallClosure => {
                debug_assert_eq!(constructor.opcode(), Opcode::MakeClosure);
                if let ClosureTarget::Exact(index) = ClosureTarget::decode(constructor) {
                    caller.closure_sites[op.a() as usize]
                        .as_mut()
                        .expect("checked closure slot")
                        .exact = Some(index);
                }
            }
            Opcode::CallInterface => {
                debug_assert_eq!(constructor.opcode(), Opcode::MakeInterface);
                interfaces.bind_script(caller, pc, constructor.extension().bits());
            }
            _ => unreachable!("verified dynamic call"),
        }
    }
    Ok(())
}

// Keep one record per Compact start, including targets of incoming loop
// edges. A retired call or staging operation transfers to its successor.
fn project_iteration(record: &mut PreparedInstruction, action: Action, ordinal: usize) {
    let (dispatch, lanes, payload) = match action {
        Action::Bounds {
            first,
            limit,
            start,
            end,
        } => (Dispatch::RangeBounds, [first, start, limit], end),
        Action::Skip => {
            // Both records fall through. The displaced next() is a
            // polling transfer, unlike a staging move. The linked jump
            // already handles publication at the original word.
            let transfer = if record.original_opcode() == Opcode::CallDirect {
                Opcode::JumpBack
            } else {
                Opcode::Jump
            };
            (Dispatch::Word(transfer), [0; 3], ordinal as u32 + 1)
        }
        Action::Open {
            cursor,
            first,
            limit,
            ty,
            inclusive,
        } => {
            let (_, signed) = ty.integer_layout().expect("verified integer cursor");
            let dispatch = if signed {
                Dispatch::RangeOpenSigned
            } else {
                Dispatch::RangeOpenUnsigned
            };
            (dispatch, [cursor, first, limit], u32::from(inclusive))
        }
        Action::Test { cursor, dst } => {
            (Dispatch::Word(Opcode::MoveScalar), [dst, cursor + 2, 0], 0)
        }
        Action::Yield { cursor, dst, .. } => (Dispatch::RangeYield, [dst, cursor, 0], 0),
    };
    record.replace_action(dispatch, lanes, payload);
}

impl BodyLink<'_> {
    // A patch can resolve a small local operand to a large body or stable
    // slot. Only the decoded instruction names the resolved function.
    fn bind_script(
        &mut self,
        op: &DecodedInstruction,
        record: &mut PreparedInstruction,
    ) -> Result<(), LinkError> {
        match op.operands {
            Operands::CallDirect { target, .. } if op.opcode == Opcode::CallDirect => {
                let slot = self.slots[target as usize].expect("verified named direct target");
                record.relocate_script_target(slot.index() as u32);
            }
            Operands::CallDirect { target, .. } | Operands::MakeFuture { target, .. } => {
                self.child(BodyIndex::new(target))?;
                record.relocate_script_target(target);
            }
            Operands::MakeClosure { target, .. } => {
                let wire = FunctionRef::new(target as usize);
                let target = ClosureTarget::link(self.slots, wire);
                match target {
                    ClosureTarget::Named(_) => {
                        self.named
                            .try_reserve(1)
                            .map_err(|_| LinkError::Allocation("named callable"))?;
                        self.named.insert(wire);
                    }
                    ClosureTarget::Exact(child) => self.child(child)?,
                }
                target.bind(record);
            }
            _ => {}
        }
        Ok(())
    }
}

/// Moves have no access row. An ordinary root can still overwrite a stage
/// that held a wider value on another path. Script results, await and static
/// stores have their own publication and retry boundaries.
fn select_components(map: &Frame, ordinal: usize, record: &mut PreparedInstruction) {
    let source = || map.home(record.b() as usize).is_some();
    record.dispatch = match record.dispatch {
        Dispatch::Word(Opcode::MoveRef) if source() => Dispatch::ComponentMove,
        Dispatch::Word(Opcode::MoveToOutRef)
            if source() || map.stage(record.a() as usize).capacity.roots != 0 =>
        {
            Dispatch::ComponentStage
        }
        Dispatch::Word(
            Opcode::CallDirect
            | Opcode::CallClosure
            | Opcode::CallInterface
            | Opcode::CallHelper
            | Opcode::Await
            | Opcode::StoreStaticRef
            | Opcode::ReturnRef,
        ) => return,
        _ if map.access(ordinal).is_none() => return,
        Dispatch::WideField => Dispatch::ComponentWideField,
        action if action.storage_safe() => Dispatch::ComponentSafeStorage,
        Dispatch::Word(Opcode::CallNative) => Dispatch::ComponentNative,
        Dispatch::Word(Opcode::MakeClosure) => Dispatch::ComponentClosure,
        _ => Dispatch::ComponentEffect,
    };
}

type LinkedProjection = (
    Projection,
    Box<[ScalarOperation]>,
    Arc<Constants>,
    Option<Arc<LocalRoots>>,
    Option<Box<Frame>>,
);

impl Projection {
    pub(super) fn record(&self, pc: ExecPc) -> PreparedInstruction {
        self.records[pc.0 as usize].without_components()
    }

    pub(super) fn link(
        body: &CompactFunction,
        facts: BodyFacts<'_>,
        frame: &FrameLayout,
        aggregate_sites: &[AggregateSite],
        storage_sites: &[StorageSite],
        link: &mut BodyLink<'_>,
        cancel: &CancellationToken,
    ) -> Result<LinkedProjection, LinkError> {
        let starts = facts.starts;
        // Program liveness excludes Watch. Keep every result in bodies with
        // debugger locals, and fall back to materialization without a map.
        let roots = facts
            .roots
            .as_deref()
            .filter(|_| body.debug.locals.is_empty());
        let mut records = Vec::with_capacity(facts.decoded.len());
        let mut switches = Vec::new();
        let mut linked_tables = Vec::new();
        linked_tables
            .try_reserve_exact(body.switches.len())
            .map_err(|_| LinkError::Allocation("switch index"))?;
        linked_tables.resize(body.switches.len(), None);
        let mut numeric_sites = Vec::new();
        let mut constants = Selection::default();
        for (ordinal, op) in facts.decoded.iter().enumerate() {
            poll(cancel)?;
            let view = InstructionWords::at(&body.words, op.start_pc)
                .expect("verified compact instruction framing");
            let mut record = view.resolve();
            link.bind_script(op, &mut record)?;
            if let Some(action) = facts.iteration.and_then(|plan| plan.action(ordinal)) {
                project_iteration(&mut record, action, ordinal);
                records.push(record);
                continue;
            }
            frame.relocate(&mut record);
            if matches!(
                op.opcode,
                Opcode::GetStructFieldRef | Opcode::SetStructFieldRef
            ) && record.extension().bits() & NESTED != 0
            {
                record.replace_action(
                    Dispatch::WideField,
                    [record.a(), record.b(), 0],
                    record.extension().bits() & !NESTED,
                );
            }
            StorageSite::bind(
                storage_sites,
                &mut record,
                link.storage_layouts,
                roots,
                op.start_pc as u32,
            );
            let safe = |src: u32| opaque_storage_reference(body.refs[src as usize].semantic_type());
            match record.dispatch {
                Dispatch::Word(Opcode::SetStructFieldRef) if safe(record.b()) => {
                    record.dispatch = Dispatch::SafeSetStructFieldRef;
                }
                Dispatch::Word(Opcode::ArraySetRef) if safe(record.c()) => {
                    record.dispatch = Dispatch::SafeArraySetRef;
                }
                _ => {}
            }
            if let Some(map) = facts.values.as_deref() {
                select_components(map, ordinal, &mut record);
            }
            if op.opcode == Opcode::MakeEnum {
                // Only these shapes can retire every staged root without
                // consulting the frame bounds inside a register segment.
                match aggregate_site(aggregate_sites, storage_sites, record.extension().bits()) {
                    AggregateSite::DirectRef | AggregateSite::NestedEnum { .. } => {
                        let safe = link.linked.aggregates.opaque_variant_inputs(op.operands);
                        let single =
                            body.max_out_refs == 1 && record.a() as usize == body.refs.len();
                        record.dispatch = match (record.dispatch, safe, single) {
                            (Dispatch::ComponentEffect, true, _) => Dispatch::ComponentSafeStorage,
                            (Dispatch::ComponentEffect, false, _) => Dispatch::ComponentEffect,
                            (_, true, true) => Dispatch::SafeEnumRef,
                            (_, true, false) => Dispatch::SafeEnumPortable,
                            (_, false, true) => Dispatch::EnumRef,
                            (_, false, false) => Dispatch::EnumPortable,
                        };
                    }
                    AggregateSite::InlineEnum { tag, payload }
                        if record.dispatch == Dispatch::Word(Opcode::MakeEnum) =>
                    {
                        if body.max_out_refs == 0 {
                            record.specialize_inline_enum(tag, payload);
                        } else {
                            record.dispatch = Dispatch::EnumPortable;
                        }
                    }
                    _ => {}
                }
            } else if matches!(
                op.opcode,
                Opcode::LoadString
                    | Opcode::LoadStringWide
                    | Opcode::LoadConst
                    | Opcode::LoadConstWide
            ) {
                link.linked.constants.select(&mut constants, &mut record)?;
            } else if op.opcode == Opcode::Switch {
                let index = view.index() as usize;
                let linked = match linked_tables[index] {
                    Some(linked) => linked,
                    None => {
                        let linked = switches.len() as u32;
                        switches
                            .try_reserve(1)
                            .map_err(|_| LinkError::Allocation("switch tables"))?;
                        switches.push(PreparedSwitch::link(&body.switches[index], cancel)?);
                        linked_tables[index] = Some(linked);
                        linked
                    }
                };
                record.relocate_switch(linked, op.start_pc as u32);
            } else if op.branch_offset_base().is_some() {
                record.relocate_branch(start(&starts, record.branch_target()).0);
            }
            if let Operands::Numeric { op, .. } | Operands::NumericImm { op, .. } = op.operands {
                let operation = op.contract().expect("verified numeric contract").evaluation;
                numeric::prepare(&mut record, operation, &mut numeric_sites);
            }
            records.push(record);
        }
        for candidate in facts.tail_calls {
            poll(cancel)?;
            records[start(&starts, candidate.call_pc).0 as usize].certify_self_tail();
        }
        for (site, park) in facts.parks.iter().enumerate() {
            poll(cancel)?;
            records[park.ordinal as usize].relocate_await(site as u32);
        }
        Ok((
            Self {
                starts,
                records: records.into_boxed_slice(),
                switches: switches.into_boxed_slice(),
                parks: facts.parks,
            },
            numeric_sites.into_boxed_slice(),
            link.linked.constants.finish(constants),
            facts.roots,
            facts.values,
        ))
    }

    pub(super) fn start(&self, word: usize) -> ExecPc {
        start(&self.starts, word)
    }
}

impl PreparedFunc {
    /// Borrow the first record, module constants and linked storage sites.
    /// A verified scalar load addresses the u64 at byte 8 of a 16-byte
    /// tagged entry. No pointer may outlive the current body loan.
    #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
    pub(crate) fn segment_bases(&self) -> (*const PreparedInstruction, *const u8, *const u8) {
        (
            self.suffix(ExecPc(0)).as_ptr(),
            self.constants_ptr(),
            self.storage_sites.as_ptr().cast(),
        )
    }

    /// Resolve the layout of an array constructor, including the temporary
    /// string array used by concatenation.
    pub(crate) fn array_storage(&self, dst: u32) -> ArrayStorage {
        StorageSite::index(&self.storage_sites, dst)
            .map_or(ArrayStorage::plain(ArrayKind::Ref), |i| {
                self.storage_sites[i].storage
            })
    }

    pub(crate) fn discards_empty_read(op: &PreparedInstruction) -> bool {
        op.extension().bits() & DISCARD_EMPTY != 0
    }

    /// A reference transfer uses the layout of its own leased body.
    #[inline]
    pub(crate) fn array_transfer(&self, op: &PreparedInstruction) -> ArrayStorage {
        (op.extension().bits() & !DISCARD_EMPTY)
            .checked_sub(1)
            .map_or(ArrayStorage::plain(ArrayKind::Ref), |site| {
                self.storage_sites[site as usize].storage
            })
    }

    /// MakeStruct uses a plain site index. A grouped transfer borrows
    /// the mapping for the lifetime of the selected body.
    #[inline]
    pub(crate) fn mapped_struct(&self, index: u32) -> Option<&StructStorage> {
        match &self.aggregate_sites[index as usize] {
            AggregateSite::Mapped(storage) => Some(storage),
            _ => None,
        }
    }

    /// Metadata for non-field aggregate operations.
    #[inline]
    pub(crate) fn aggregate_site(&self, index: u32) -> AggregateSite {
        aggregate_site(&self.aggregate_sites, &self.storage_sites, index)
    }

    /// Start or redirect sequential execution within this body.
    #[inline]
    pub(crate) fn suffix(&self, pc: ExecPc) -> &[PreparedInstruction] {
        &self.projection.records[pc.0 as usize..]
    }

    /// Recover the ordinal from a suffix of this same leased record array.
    #[inline]
    pub(crate) fn position(&self, suffix: &[PreparedInstruction]) -> ExecPc {
        let index = self.projection.records.len() - suffix.len();
        debug_assert_eq!(self.projection.records[index..].as_ptr(), suffix.as_ptr());
        ExecPc(index as u32)
    }

    /// Only the selected lease can translate a frame PC back to source words.
    pub(crate) fn word_pc(&self, pc: ExecPc) -> usize {
        self.projection
            .starts
            .word(pc.0)
            .expect("admitted instruction")
    }

    /// Import a verified word start from the external execution projection.
    pub(crate) fn exec_pc(&self, word: usize) -> ExecPc {
        self.projection.start(word)
    }

    /// Validate an external word before using the selected body's record.
    pub(crate) fn checked_instruction(
        &self,
        word: usize,
    ) -> Option<(ExecPc, &PreparedInstruction)> {
        let pc = ExecPc(self.projection.starts.instruction(word)?);
        Some((pc, self.projection.records.get(pc.0 as usize)?))
    }

    /// Lookup by original word, including interior origin keys. This does not
    /// grant permission to execute at an interior word.
    pub(crate) fn instruction(&self, word: usize) -> PreparedInstruction {
        *self.record(ExecPc(
            self.projection
                .starts
                .containing(word)
                .expect("verified word"),
        ))
    }

    #[inline]
    pub(crate) fn record(&self, pc: ExecPc) -> &PreparedInstruction {
        &self.projection.records[pc.0 as usize]
    }

    #[inline]
    pub(crate) fn switch_target(&self, instruction: &PreparedInstruction, selector: u64) -> ExecPc {
        let offset = self.projection.switches[instruction.index() as usize].offset(selector);
        // V-EDGE established a forward instruction start for this exact use.
        self.exec_pc(instruction.switch_base() + offset as usize)
    }

    pub(crate) fn park(&self, pc: ExecPc) -> Option<&ParkLiveness> {
        let record = self.projection.records.get(pc.0 as usize)?;
        (record.opcode() == Opcode::Await).then(|| &self.projection.parks[record.index() as usize])
    }

    #[cfg(test)]
    pub(crate) fn packed_instructions(&self) -> impl Iterator<Item = PreparedInstruction> + '_ {
        self.projection.records[self.entry_pc.0 as usize..]
            .iter()
            .copied()
    }
}

/// One sorted table per used definition in this body. Offsets remain
/// relative until dispatch selects an arm at a particular instruction.
#[derive(Debug)]
struct PreparedSwitch {
    cases: Box<[(u64, i32)]>,
    default: i32,
}

impl PreparedSwitch {
    fn link(table: &SwitchTable, cancel: &CancellationToken) -> Result<Self, LinkError> {
        let mut cases = Vec::new();
        cases
            .try_reserve_exact(table.cases.len())
            .map_err(|_| LinkError::Allocation("switch cases"))?;
        for case in &table.cases {
            poll(cancel)?;
            let bits = case
                .choice
                .scalar_bits()
                .expect("verified scalar switch choice");
            cases.push((bits, case.offset));
        }
        cases.sort_unstable_by_key(|&(bits, _)| bits);
        poll(cancel)?;
        Ok(Self {
            cases: cases.into_boxed_slice(),
            default: table.default,
        })
    }

    fn offset(&self, selector: u64) -> i32 {
        // Try a consecutive run from the first key. Full equality also
        // rejects any offset truncated on a narrower host.
        if let Some(&(first, _)) = self.cases.first()
            && let Some(&(key, target)) = self.cases.get(selector.wrapping_sub(first) as usize)
            && key == selector
        {
            return target;
        }
        self.cases
            .binary_search_by_key(&selector, |&(bits, _)| bits)
            .map_or(self.default, |index| self.cases[index].1)
    }
}
