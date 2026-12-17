//! Project verified word addresses into the selected body's execution order.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactFunction, SwitchTable},
    verify::{KnownReceiver, ParkLiveness, effects::FieldReuse, iteration::Action},
    word::{
        CompactOp, DecodedInstruction, MAX_FUNCTION_WORDS, Opcode, Operands,
        read::{Dispatch, InstructionWords, PreparedInstruction},
    },
};
use kagari_exec::{
    heap::ArrayKind, layout::storage::ArrayStorage,
    numeric_exec::payload::operation::ScalarOperation,
};
use std::{collections::BTreeMap, mem::offset_of};

use super::{
    ActiveSlot, BodyFacts, ClosureTarget, ExecPc, LinkError, PreparedFunc,
    aggregate::{AggregateSite, NESTED_PAYLOAD},
    frame::FrameLayout,
    inline::InlineAction,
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
        // Ordinary struct field operands are u16 offsets. Use the free
        // high bit only until the prepared dispatch has been selected.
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
    fn bind(sites: &[Self], record: &mut PreparedInstruction) {
        let (local, flag) = match record.opcode() {
            Opcode::MakeEnum if record.extension().bits() == NESTED => (record.c(), NESTED),
            Opcode::GetEnumPayloadRef if record.flags_c() == NESTED_PAYLOAD => (record.a(), NESTED),
            Opcode::ArrayGetRef | Opcode::ArraySetRef => (record.a(), 0),
            _ => return,
        };
        if let Some(site) = Self::index(sites, local) {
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

/// Rank of the first start in a 32-word block, and one bit per start. No
/// reverse table per instruction. Single-word bodies need no index at all.
#[derive(Debug, Default, Clone, Copy)]
struct Block {
    first: u32,
    starts: u32,
}

#[derive(Debug)]
struct Starts(Box<[Block]>);

impl Starts {
    fn link(
        decoded: &[DecodedInstruction],
        words: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        if decoded.len() == words {
            return Ok(Self(Box::default()));
        }
        let mut blocks = vec![Block::default(); words.div_ceil(32)];
        for (index, op) in decoded.iter().enumerate() {
            poll(cancel)?;
            let block = &mut blocks[op.start_pc / 32];
            if block.starts == 0 {
                block.first = index as u32;
            }
            block.starts |= 1 << (op.start_pc % 32);
        }
        // A final extension can occupy a block by itself. It has no start
        // to select, but still belongs to the previous instruction.
        if let Some(last) = blocks.last_mut()
            && last.starts == 0
        {
            last.first = decoded.len() as u32;
        }
        Ok(Self(blocks.into_boxed_slice()))
    }

    fn containing(&self, word: usize) -> ExecPc {
        if self.0.is_empty() {
            return ExecPc(u32::try_from(word).expect("verified word PC"));
        }
        let block = self.0[word / 32];
        let through_word = block.starts & (u32::MAX >> (31 - word % 32));
        ExecPc(block.first + through_word.count_ones() - 1)
    }

    fn start(&self, word: usize) -> ExecPc {
        self.try_start(word).expect("verified instruction start")
    }

    // A single-word projection has no bitmap. Its caller must still check
    // the record count when accepting an externally supplied PC.
    fn try_start(&self, word: usize) -> Option<ExecPc> {
        if self.0.is_empty() {
            return Some(ExecPc(u32::try_from(word).ok()?));
        }
        let block = self.0.get(word / 32)?;
        (block.starts & (1 << (word % 32)) != 0).then(|| self.containing(word))
    }

    fn word(&self, pc: ExecPc) -> usize {
        if self.0.is_empty() {
            return pc.0 as usize;
        }
        let index = self.0.partition_point(|block| block.first <= pc.0) - 1;
        let Block { first, mut starts } = self.0[index];
        for _ in first..pc.0 {
            starts &= starts - 1;
        }
        index * 32 + starts.trailing_zeros() as usize
    }

    fn target(&self, base: usize, offset: i64) -> ExecPc {
        let word = usize::try_from(base as i64 + offset).expect("verified relative target");
        self.start(word)
    }
}

#[derive(Debug)]
pub(super) struct Projection {
    starts: Starts,
    records: Box<[PreparedInstruction]>,
    switches: Box<[PreparedSwitch]>,
    parks: Box<[ParkLiveness]>,
}

/// Keep stable slot and original operands. Only a frame of this image
/// may use the substituted operation after ordinary slot selection.
pub(super) fn select_calls(
    bodies: &mut [PreparedFunc],
    slots: &[ActiveSlot],
    receivers: &[KnownReceiver],
    reuses: &[FieldReuse],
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
                if let ClosureTarget::Exact(index) =
                    ClosureTarget::decode(constructor.extension().function_target())
                {
                    caller.closure_sites[op.a() as usize]
                        .as_mut()
                        .expect("checked closure slot")
                        .exact = Some(index);
                }
            }
            Opcode::CallInterface => {
                debug_assert_eq!(constructor.opcode(), Opcode::MakeInterface);
                interfaces.bind_script(caller, pc, constructor.extension().bits(), slots);
            }
            _ => unreachable!("verified dynamic call"),
        }
    }
    // Classify once per stable slot, after constant and field relocation.
    // Discard the eligibility bitmap once the records are marked.
    let mut eligible = Vec::with_capacity(slots.len());
    for slot in slots {
        poll(cancel)?;
        let body = &bodies[slot.body.index() as usize];
        eligible.push(body.inline_action.is_some());
    }
    for body in bodies.iter_mut() {
        for call in &mut body.projection.records {
            poll(cancel)?;
            if call.dispatch == Dispatch::Word(Opcode::CallDirect) && !call.is_self_tail() {
                let slot = call.extension().function_target() as usize;
                if eligible[slot] {
                    call.dispatch = Dispatch::InlineCall;
                }
            }
        }
    }
    for site in reuses {
        poll(cancel)?;
        let records = &mut bodies[site.function.index()].projection.records;
        let call = site.call as usize;
        if records[call].dispatch == Dispatch::InlineCall {
            records[call].dispatch = Dispatch::InlineCallAndCopy;
        }
        records[call + 1].specialize_field_read(site.source);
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
        Action::Skip => (Dispatch::Word(Opcode::Jump), [0; 3], ordinal as u32 + 1),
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

impl Projection {
    pub(super) fn link(
        body: &CompactFunction,
        facts: BodyFacts<'_>,
        frame: &FrameLayout,
        aggregate_sites: &[AggregateSite],
        storage_sites: &[StorageSite],
        numeric_sites: &mut Vec<ScalarOperation>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let starts = Starts::link(facts.decoded, body.words.len(), cancel)?;
        let mut records = Vec::with_capacity(facts.decoded.len());
        let mut switches = Vec::new();
        for (ordinal, op) in facts.decoded.iter().enumerate() {
            poll(cancel)?;
            let view = InstructionWords::at(&body.words, op.start_pc)
                .expect("verified compact instruction framing");
            let mut record = view.resolve();
            if let Some(action) = facts.iteration.and_then(|plan| plan.action(ordinal)) {
                project_iteration(&mut record, action, ordinal);
                records.push(record);
                continue;
            }
            frame.relocate(&mut record, op);
            if let Some(action) = facts.groups.and_then(|plan| plan.action(ordinal)) {
                frame.project_group(&mut record, action);
                records.push(record);
                continue;
            }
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
            StorageSite::bind(storage_sites, &mut record);
            if op.opcode == Opcode::MakeEnum {
                // Only these shapes can retire every staged root without
                // consulting the frame bounds inside a register segment.
                match aggregate_site(aggregate_sites, storage_sites, record.extension().bits()) {
                    AggregateSite::InlineEnum { tag, payload } if body.max_out_refs == 0 => {
                        record.specialize_inline_enum(tag, payload);
                    }
                    AggregateSite::DirectRef | AggregateSite::NestedEnum { .. }
                        if body.max_out_refs == 1 && record.a() as usize == body.refs.len() =>
                    {
                        record.dispatch = Dispatch::EnumRef;
                    }
                    AggregateSite::DirectRef
                    | AggregateSite::NestedEnum { .. }
                    | AggregateSite::InlineEnum { .. } => {
                        record.dispatch = Dispatch::EnumPortable;
                    }
                    _ => {}
                }
            } else if op.opcode == Opcode::Switch {
                let table = &body.switches[view.index() as usize];
                record.relocate_switch(switches.len() as u32);
                switches.push(PreparedSwitch::link(op.start_pc, table, &starts, cancel)?);
            } else if op.branch_offset_base().is_some() {
                record.relocate_branch(starts.start(record.branch_target()).0);
            }
            if let Operands::Numeric { op, .. } | Operands::NumericImm { op, .. } = op.operands {
                let operation = op.contract().expect("verified numeric contract").evaluation;
                numeric::prepare(&mut record, operation, numeric_sites);
            }
            records.push(record);
        }
        for candidate in facts.tail_calls {
            poll(cancel)?;
            records[starts.start(candidate.call_pc).0 as usize].certify_self_tail();
        }
        for (site, park) in facts.parks.iter().enumerate() {
            poll(cancel)?;
            records[park.ordinal as usize].relocate_await(site as u32);
        }
        Ok(Self {
            starts,
            records: records.into_boxed_slice(),
            switches: switches.into_boxed_slice(),
            parks: facts.parks,
        })
    }

    // A conditional exit can leave the rest of the function entirely opaque.
    // Inline just the successful return edge. The other edge retains its
    // original PC, calls, cleanups and diagnostics.
    pub(super) fn conditional_exit(&self) -> Option<InlineAction> {
        // The first field receiver must be a parameter:
        // no instruction has yet defined another local. Verification also
        // proves the return type and the comparison's boolean destination.
        let code = self.records.as_ref();
        match code {
            [load, constant, compare, branch, ..]
                if load.opcode() == Opcode::GetStructFieldScalar
                    && matches!(constant.opcode(), Opcode::LoadConst | Opcode::LoadConstWide)
                    && compare.dispatch == Dispatch::Word(Opcode::NumericBinary)
                    && matches!(branch.opcode(), Opcode::JumpIfTrue | Opcode::JumpIfFalse)
                    && branch.branch_target() > 3
                    && code[branch.branch_target()].opcode() == Opcode::ReturnUnit
                    && load.b() != constant.a()
                    && compare.b() == load.b()
                    && compare.c() == constant.a()
                    && branch.a() == compare.a() =>
            {
                Some(InlineAction::Conditional {
                    constant: constant.index(),
                    operation: compare.extension().bits(),
                    expected: branch.opcode() == Opcode::JumpIfTrue,
                })
            }
            _ => None,
        }
    }

    pub(super) fn start(&self, word: usize) -> ExecPc {
        self.starts.start(word)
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

    /// A reference transfer uses the layout of its own leased body.
    #[inline]
    pub(crate) fn array_transfer(&self, op: &PreparedInstruction) -> ArrayStorage {
        op.extension()
            .bits()
            .checked_sub(1)
            .map_or(ArrayStorage::plain(ArrayKind::Ref), |site| {
                self.storage_sites[site as usize].storage
            })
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
        self.projection.starts.word(pc)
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
        let pc = self.projection.starts.try_start(word)?;
        Some((pc, self.projection.records.get(pc.0 as usize)?))
    }

    /// Lookup by original word, including interior origin keys. This does not
    /// grant permission to execute at an interior word.
    pub(crate) fn instruction(&self, word: usize) -> PreparedInstruction {
        *self.record(self.projection.starts.containing(word))
    }

    #[inline]
    pub(crate) fn record(&self, pc: ExecPc) -> &PreparedInstruction {
        &self.projection.records[pc.0 as usize]
    }

    #[inline]
    pub(crate) fn switch_target(&self, instruction: &PreparedInstruction, selector: u64) -> ExecPc {
        self.projection.switches[instruction.index() as usize].target(selector)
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

/// Offsets are relative to the use, not the table. Even a shared wire table
/// has distinct destinations at each site; verification budgets each use.
#[derive(Debug)]
struct PreparedSwitch {
    cases: Box<[(u64, ExecPc)]>,
    default: ExecPc,
}

impl PreparedSwitch {
    fn link(
        base: usize,
        table: &SwitchTable,
        starts: &Starts,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut cases = Vec::with_capacity(table.cases.len());
        for case in &table.cases {
            poll(cancel)?;
            let bits = case
                .choice
                .scalar_bits()
                .expect("verified scalar switch choice");
            cases.push((bits, starts.target(base, i64::from(case.offset))));
        }
        cases.sort_unstable_by_key(|&(bits, _)| bits);
        poll(cancel)?;
        Ok(Self {
            cases: cases.into_boxed_slice(),
            default: starts.target(base, i64::from(table.default)),
        })
    }

    fn target(&self, selector: u64) -> ExecPc {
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
