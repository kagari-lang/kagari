//! Complete interpreter values. A function without component positions
//! continues to use the Compact offsets as-is. Heap and native operations
//! borrow their original Compact cells only during the transfer.
mod boundary;
pub(super) mod value;

use self::value::Value;
use super::{
    CallFrame, Execution, Fault,
    aggregate::{TailAllocation, require_variant},
    arrays::Element,
    dispatch::FrameEffect,
    roots::RootSite,
    scratch::Registers,
};
use crate::{
    code::{ExecPc, PreparedFunc, aggregate::AggregateSite},
    heap::GcSlot,
    native::binding::NativeInvoker,
};
use kagari_bytecode::{
    verify::frame::{Access, Frame, Home},
    word::{
        Opcode,
        read::{Dispatch, PreparedInstruction},
    },
};
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::SlotBank},
    layout::frame::{Case, Offset, Part, Width},
};

impl CallFrame {
    #[inline]
    pub(super) fn absolute(self, start: Offset) -> Offset {
        Offset {
            roots: self.ref_base as usize + start.roots,
            scalars: self.scalar_base as usize + start.scalars,
        }
    }
}

/// Drop every staged root, preserving the component locals between windows.
/// Callers pass the active reference bank starting at this frame's base.
#[inline(always)]
pub(super) fn clear_arguments(refs: &mut [GcSlot], body: &PreparedFunc) {
    refs[body.local_refs..body.bank_extents[0]].fill(GcSlot::NULL);
    if let Some(layout) = body.values.as_deref() {
        refs[layout.locals.roots..layout.extent[0]].fill(GcSlot::NULL);
    }
}

impl Registers<'_> {
    #[inline]
    pub(super) fn value(&self, home: &Home) -> Value {
        Value::load(home.start, home.layout.width, self.refs, self.scalars)
    }

    /// Commit a validated tag and clear every inactive word. The payload
    /// follows immediately, without any fallible operation or safepoint.
    /// Wide storage also requires the inactive scalar positions to be zero.
    #[inline]
    fn prepare_copy(&mut self, home: &Home, tag: u16, first: Width, tail: Width) -> Offset {
        let start = home.start;
        let payload = start.plus(first);
        if home.layout.tagged() {
            let end = start.plus(home.layout.width);
            self.scalars[start.scalars] = u64::from(tag);
            self.scalars[start.scalars + 1..payload.scalars].fill(0);
            self.refs[payload.plus(tail).roots..end.roots].fill(GcSlot::NULL);
        }
        payload
    }

    /// Copies between whole homes are infallible. No frame can observe a
    /// component until both banks have been copied. The allocator gives
    /// distinct locals, stages and frames disjoint homes. A move back to
    /// the original home is also valid.
    #[inline(always)]
    pub(super) fn copy_value(&mut self, src: Offset, dst: Offset, width: Width) {
        for i in 0..usize::from(width.roots) {
            self.refs[dst.roots + i] = self.refs[src.roots + i];
        }
        for i in 0..usize::from(width.scalars) {
            self.scalars[dst.scalars + i] = self.scalars[src.scalars + i];
        }
    }

    /// The argument position may have held a different type on a prior edge.
    #[inline(never)]
    pub(super) fn copy_ref(&mut self, body: &PreparedFunc, dst: usize, src: usize) {
        if let Some(frame) = body.values.as_deref() {
            let source = frame.home(src);
            if dst >= body.local_refs {
                let stage = frame.stage(dst);
                let mut end = stage.start;
                if let Some(home) = source {
                    self.copy_value(home.start, stage.start, home.layout.width);
                    end = end.plus(home.layout.width);
                }
                if end.roots < stage.start.roots + usize::from(stage.capacity.roots) {
                    self.refs[end.roots..stage.start.plus(stage.capacity).roots].fill(GcSlot::NULL);
                }
            } else if let Some(source) = source {
                let target = frame.home(dst).expect("exact value copy");
                self.copy_value(source.start, target.start, source.layout.width);
                return;
            }
        }
        self.refs[dst] = self.refs[src];
    }

    /// Only a nested payload needs to gather fields from distinct stages.
    fn construct_nested(
        &self,
        frame: &Frame,
        home: &Home,
        case: &Case,
        ordinal: u16,
        args: [usize; 2],
    ) -> Value {
        let mut value = Value::EMPTY;
        if home.layout.tagged() {
            value.scalars[0] = u64::from(ordinal);
        }
        for field in &case.fields {
            let r = args[0] + usize::from(field.argument.roots);
            match &field.part {
                Part::Root => {
                    value.roots[usize::from(field.first.roots)] = self.refs[r];
                }
                Part::Scalar(_) => {
                    value.scalars[usize::from(field.first.scalars)] =
                        self.scalars[args[1] + usize::from(field.argument.scalars)];
                }
                Part::Value(child) => {
                    let start = frame.stage(r).start;
                    let child_value = Value::load(start, child.width, self.refs, self.scalars);
                    value.insert(field.first, child.width, child_value);
                }
            }
        }
        value
    }

    #[inline]
    fn project(
        &mut self,
        frame: &Frame,
        home: &Home,
        access: &Access,
        dst: usize,
    ) -> Result<(), Fault> {
        let layout = &home.layout;
        if layout.tagged() {
            require_variant(access.case, self.scalars[home.start.scalars] as u16)?;
        }
        let field = access.projection.ok_or(Fault::InvalidAggregateLayout)?;
        let target = if access.output.is_some() {
            frame.home(dst).expect("verified child layout").start
        } else {
            // An ordinary Compact destination names just one bank.
            Offset {
                roots: dst,
                scalars: dst,
            }
        };
        self.copy_value(home.start.plus(field.first), target, field.width);
        Ok(())
    }

    /// Local operations and Host retention checks never collect. An
    /// operand with a managed representation uses the usual heap operation.
    #[inline]
    fn local_value(
        &mut self,
        body: &PreparedFunc,
        record: &PreparedInstruction,
        access: &Access,
        check_storage: impl FnOnce(&[GcSlot]) -> Result<(), Fault>,
    ) -> Result<bool, Fault> {
        let frame = body.values.as_deref().expect("component frame");
        let a = record.a() as usize;
        let b = record.b() as usize;
        let op = record.opcode();
        match op {
            Opcode::MakeEnum | Opcode::MakeTuple | Opcode::MakeStruct => {
                let Some(home) = frame.home(record.c() as usize) else {
                    return Ok(false);
                };
                let case = home
                    .layout
                    .case(access.case)
                    .ok_or(Fault::InvalidAggregateLayout)?;
                if let Some(first) = case.copy_at {
                    // Both outgoing windows precede every component home.
                    let src = Offset {
                        roots: a,
                        scalars: b,
                    };
                    if home.layout.tagged() && case.tail.roots != 0 {
                        check_storage(&self.refs[a..src.plus(case.tail).roots])?;
                    }
                    let dst = self.prepare_copy(home, access.case, first, case.tail);
                    self.copy_value(src, dst, case.tail);
                } else {
                    let value = self.construct_nested(frame, home, case, access.case, [a, b]);
                    if home.layout.tagged() && home.layout.width.roots != 0 {
                        check_storage(&value.roots[..usize::from(home.layout.width.roots)])?;
                    }
                    value.store(home.start, home.layout.width, self);
                }
                clear_arguments(self.refs, body);
            }
            Opcode::EnumTag | Opcode::TestEnumVariant => {
                let Some(home) = frame.home(a) else {
                    return Ok(false);
                };
                let tag = self.scalars[home.start.scalars];
                self.scalars[b] = if op == Opcode::TestEnumVariant {
                    u64::from(tag == u64::from(access.case))
                } else {
                    tag
                };
            }
            Opcode::GetStructFieldRef
            | Opcode::GetStructFieldScalar
            | Opcode::GetTupleFieldRef
            | Opcode::GetTupleFieldScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar => {
                let Some(home) = frame.home(a) else {
                    return Ok(false);
                };
                self.project(frame, home, access, b)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

impl Execution<'_> {
    /// Initializers park the same ordinal and retry. Only a completed
    /// managed effect can import its result and consume temporary roots.
    #[inline(never)]
    pub(super) fn component_effect(
        &mut self,
        pc: ExecPc,
        body: &PreparedFunc,
        needs_host_checks: bool,
        effect: RootSite,
    ) -> Result<FrameEffect, Fault> {
        let access = body.access(pc).expect("linked component effect");
        let record = body.record(pc).without_components();
        if self.prepare_frame_access(pc, body, &record, access, needs_host_checks, effect)? {
            return Ok(FrameEffect::Continue);
        }
        let frame = *self
            .scratch
            .frames
            .last()
            .expect("published component site");
        let result = if record.opcode() == Opcode::MakeEnum
            && self
                .scratch
                .registers(frame)
                .try_make_enum(body, &record, needs_host_checks)
        {
            FrameEffect::Continue
        } else {
            self.execute_effect(frame, body, &record)?
        };
        if matches!(result, FrameEffect::Continue) {
            self.scratch
                .registers(frame)
                .complete_effect(self.heap, body, access)?;
        }
        Ok(result)
    }

    /// Both Native adapters commit the logical destination themselves.
    #[inline(never)]
    pub(super) fn component_native(
        &mut self,
        pc: ExecPc,
        body: &PreparedFunc,
        needs_host_checks: bool,
        effect: RootSite,
        call: RootSite,
    ) -> Result<(), Fault> {
        let access = body.access(pc).expect("linked component arguments");
        let record = body.record(pc).without_components();
        if self.prepare_frame_access(pc, body, &record, access, needs_host_checks, effect)? {
            return Ok(());
        }
        let linked = self.image.native_call(record.extension().function_target());
        let frame = self.publish_site(pc, call);
        let no_reentry_failure = self.scratch.reentry_failure.is_none();
        if !self.scratch.registers(frame).try_native(
            self.heap,
            linked,
            &record,
            body,
            no_reentry_failure,
            self.cancel,
        )? {
            self.call_native(frame, body, &record, linked)?;
        }
        Ok(())
    }

    /// Keep component preparation outside the ordinary Compact loop. A
    /// completed transfer consumes the instruction. Otherwise its managed
    /// operation still owns the result and must finish the conversion.
    #[inline(never)]
    fn prepare_frame_access(
        &mut self,
        pc: ExecPc,
        body: &PreparedFunc,
        record: &PreparedInstruction,
        access: &Access,
        needs_host_checks: bool,
        effect: RootSite,
    ) -> Result<bool, Fault> {
        let frame = *self.scratch.frames.last().expect("active compact frame");
        let mut registers = self.scratch.registers(frame);
        match registers.local_value(body, record, access, |roots| {
            if needs_host_checks && !record.dispatch.storage_safe() {
                self.heap.reject_host_edges(roots)?;
            }
            Ok(())
        }) {
            Ok(true) => return Ok(true),
            Err(fault) => {
                self.publish_pc(pc);
                return Err(fault);
            }
            Ok(false) => {}
        }
        // A direct storage operation can collect before ordinary dispatch.
        // The input mask retains live locals, and staged roots have their
        // own window. Debugger entry keeps the full frame visible.
        let current = self.publish_site(pc, effect);
        if EXECUTION_CANCELLATION
            && matches!(
                record.dispatch,
                Dispatch::Word(Opcode::CallNative | Opcode::MakeFuture)
            )
            && self.cancel.check().is_err()
        {
            return Err(Fault::Cancelled);
        }
        match self.transfer_storage(current, body, record, access) {
            Ok(false) => {
                self.export_inputs(current, body, access)?;
                Ok(false)
            }
            result => {
                // A completed or faulting transfer no longer needs its
                // window. Preserve the frame's locals for fault reporting.
                if access.consumes {
                    clear_arguments(self.scratch.registers(current).refs, body);
                }
                result
            }
        }
    }

    /// Pass a complete, untraced operand to the installed storage codec.
    /// The heap and the linked Buffer operation own validation, polling
    /// and publication, just as for a machine caller. Non-contiguous
    /// literals and managed element layouts use the boundary conversion.
    fn transfer_storage(
        &mut self,
        current: CallFrame,
        body: &PreparedFunc,
        record: &PreparedInstruction,
        access: &Access,
    ) -> Result<bool, Fault> {
        let Some(run) = &access.scalars else {
            return Ok(false);
        };
        let element = |storage, count: usize| {
            Element::split(&self.image.code.descriptors.storage_layouts, storage)
                .filter(|layout| layout.words().checked_mul(count) == Some(run.len()))
        };
        let base = run.start;
        match record.dispatch {
            Dispatch::Word(Opcode::MakeStruct) => {
                let Some(storage) = body.mapped_struct(record.extension().bits()) else {
                    return Ok(false);
                };
                // One staged input per field excludes ordinary scalar arguments.
                // With no stored edges these are all inline fields, already in
                // declaration order in one contiguous scalar run.
                if access.inputs.len() != storage.fields.len() || storage.counts != [0, run.len()] {
                    return Ok(false);
                }
                let slot = self.construct_tail(
                    current,
                    [record.a(), base],
                    TailAllocation::Struct(self.resolved(current).descriptors.epoch()),
                    storage.counts,
                )?;
                self.scratch.registers(current).refs[record.c() as usize] = slot;
            }
            Dispatch::WideField => {
                let AggregateSite::WideField { offset, layout } =
                    body.aggregate_site(record.extension().bits())
                else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                if run.len() != layout.words() {
                    return Ok(false);
                }
                self.scratch.registers(current).wide_field(
                    self.heap,
                    record,
                    base,
                    offset,
                    layout.words(),
                )?;
            }
            Dispatch::Word(Opcode::ArrayGetRef | Opcode::ArraySetRef)
            | Dispatch::SafeArraySetRef => {
                let Some(layout) = element(body.array_transfer(record), 1) else {
                    return Ok(false);
                };
                self.scratch
                    .registers(current)
                    .split_access(self.heap, record, base, layout)?;
            }
            Dispatch::Word(Opcode::MakeArrayRef | Opcode::ArrayRepeatRef) => {
                let literal = record.opcode() == Opcode::MakeArrayRef;
                let count = if literal {
                    record.extension().bits()
                } else {
                    1
                };
                let Some(layout) = element(body.array_storage(record.a()), count as usize) else {
                    return Ok(false);
                };
                if literal {
                    self.make_array(current, record.a(), base, count, SlotBank::Scalar)?;
                } else {
                    self.repeat_split(current, record, base, layout)?;
                }
            }
            Dispatch::Word(Opcode::CallNative) => {
                let call = self.image.native_call(record.extension().function_target());
                let NativeInvoker::Buffer(buffer) = &call.invoker else {
                    return Ok(false);
                };
                let Some(layout) = element(buffer.storage, 1) else {
                    return Ok(false);
                };
                self.scratch.registers(current).split_buffer(
                    self.heap,
                    buffer.operation,
                    layout,
                    [record.a() as usize, record.b() as usize, base as usize],
                    self.cancel,
                )?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
