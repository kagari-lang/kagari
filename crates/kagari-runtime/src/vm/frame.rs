//! Complete interpreter values. A function without component positions
//! continues to use the Compact offsets as-is. Heap and native operations
//! borrow their original Compact cells only during the transfer.
mod boundary;
pub(super) mod value;

use self::value::Value;
use super::{CallFrame, Execution, Fault, aggregate::require_variant, scratch::Registers};
use crate::{
    code::{PreparedFunc, aggregate::AggregateSite},
    heap::GcSlot,
    native::binding::NativeInvoker,
};
use kagari_bytecode::{
    verify::frame::{Access, Frame, Home, ProjectedKind},
    word::{
        Opcode,
        read::{Dispatch, PreparedInstruction},
    },
};
use kagari_exec::{
    abi::representation::SlotBank,
    layout::{
        frame::{Case, Offset, Part, Width},
        transport::GroupLayout,
    },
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

impl Registers<'_> {
    #[inline]
    pub(super) fn value(&self, home: &Home) -> Value {
        Value::load(home.start, home.layout.width, self.refs, self.scalars)
    }

    #[inline]
    pub(super) fn assign(&mut self, home: &Home, value: Value) {
        value.store(home.start, home.layout.width, self);
    }

    /// Copies between whole homes are infallible. No frame can observe a
    /// component until both banks have been copied. The allocator gives
    /// distinct locals, stages and frames disjoint homes. A move back to
    /// the original home is also valid.
    #[inline(always)]
    pub(super) fn copy_value(&mut self, src: Offset, dst: Offset, width: Width) {
        match width.roots {
            0 => {}
            1 => self.refs[dst.roots] = self.refs[src.roots],
            2 => {
                self.refs[dst.roots] = self.refs[src.roots];
                self.refs[dst.roots + 1] = self.refs[src.roots + 1];
            }
            n => {
                for i in 0..usize::from(n) {
                    self.refs[dst.roots + i] = self.refs[src.roots + i];
                }
            }
        }
        match width.scalars {
            0 => {}
            1 => self.scalars[dst.scalars] = self.scalars[src.scalars],
            2 => {
                self.scalars[dst.scalars] = self.scalars[src.scalars];
                self.scalars[dst.scalars + 1] = self.scalars[src.scalars + 1];
            }
            3 => {
                self.scalars[dst.scalars] = self.scalars[src.scalars];
                self.scalars[dst.scalars + 1] = self.scalars[src.scalars + 1];
                self.scalars[dst.scalars + 2] = self.scalars[src.scalars + 2];
            }
            n => {
                for i in 0..usize::from(n) {
                    self.scalars[dst.scalars + i] = self.scalars[src.scalars + i];
                }
            }
        }
    }

    /// The argument position may have held a different type on a prior edge.
    #[inline]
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
                let cap_end = stage.start.roots + usize::from(stage.capacity.roots);
                if end.roots < cap_end {
                    self.refs[end.roots..cap_end].fill(GcSlot::NULL);
                }
                if source.is_some() {
                    self.refs[dst] = GcSlot::NULL;
                    return;
                }
            } else if let Some(source) = source {
                let target = frame.home(dst).expect("exact value copy");
                self.copy_value(source.start, target.start, source.layout.width);
                return;
            }
        }
        self.refs[dst] = self.refs[src];
    }

    #[inline]
    fn construct_into(
        &mut self,
        frame: &Frame,
        home: &Home,
        ordinal: u16,
        args: [usize; 2],
        needs_host_checks: bool,
        check_storage: impl FnOnce(&[GcSlot]) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        let case = home
            .layout
            .case(ordinal)
            .ok_or(Fault::InvalidAggregateLayout)?;
        let root_slots = usize::from(home.layout.width.roots);
        if needs_host_checks && home.layout.tagged && root_slots != 0 {
            let value = self.construct_staged(frame, home, case, ordinal, args);
            check_storage(&value.roots[..root_slots])?;
            self.assign(home, value);
            return Ok(());
        }
        let dst = home.start;
        if root_slots != 0 {
            self.refs[dst.roots..dst.roots + root_slots].fill(GcSlot::NULL);
        }
        if home.layout.tagged {
            self.scalars[dst.scalars] = u64::from(ordinal);
        }
        for field in &case.fields {
            let r = args[0] + usize::from(field.tail.roots);
            match &field.part {
                Part::Root => {
                    self.refs[dst.roots + usize::from(field.first.roots)] = self.refs[r];
                }
                Part::Scalar(_) => {
                    self.scalars[dst.scalars + usize::from(field.first.scalars)] =
                        self.scalars[args[1] + usize::from(field.tail.scalars)];
                }
                Part::Value(child) => {
                    let start = frame.stage(r).start;
                    self.copy_value(start, dst.plus(field.first), child.width);
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn construct_staged(
        &self,
        frame: &Frame,
        home: &Home,
        case: &Case,
        ordinal: u16,
        args: [usize; 2],
    ) -> Value {
        let mut value = Value::EMPTY;
        if home.layout.tagged {
            value.scalars[0] = u64::from(ordinal);
        }
        for field in &case.fields {
            let r = args[0] + usize::from(field.tail.roots);
            match &field.part {
                Part::Root => {
                    value.roots[usize::from(field.first.roots)] = self.refs[r];
                }
                Part::Scalar(_) => {
                    value.scalars[usize::from(field.first.scalars)] =
                        self.scalars[args[1] + usize::from(field.tail.scalars)];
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
    fn project(&mut self, frame: &Frame, access: &Access, dst: usize) -> Result<(), Fault> {
        let projected = access.projected.ok_or(Fault::InvalidAggregateLayout)?;
        if let Some(tag_slot) = projected.tag_slot {
            require_variant(access.case, self.scalars[tag_slot] as u16)?;
        }
        match projected.kind {
            ProjectedKind::Scalar => self.scalars[dst] = self.scalars[projected.start.scalars],
            ProjectedKind::Root => self.refs[dst] = self.refs[projected.start.roots],
            ProjectedKind::Value(width) => {
                let target = frame.home(dst).expect("verified child layout");
                self.copy_value(projected.start, target.start, width);
            }
        }
        Ok(())
    }

    #[inline]
    pub(super) fn clear_args(&mut self, body: &PreparedFunc) {
        if body.local_refs < body.bank_extents[0] {
            self.refs[body.local_refs..body.bank_extents[0]].fill(GcSlot::NULL);
        }
        if let Some(layout) = body.values.as_deref()
            && layout.locals.roots < layout.extent[0]
        {
            self.refs[layout.locals.roots..layout.extent[0]].fill(GcSlot::NULL);
        }
    }

    /// Local operations and Host retention checks never collect. An
    /// operand with a managed representation uses the usual heap operation.
    #[inline(never)]
    pub(super) fn local_value(
        &mut self,
        body: &PreparedFunc,
        record: &PreparedInstruction,
        access: &Access,
        needs_host_checks: bool,
        check_storage: impl FnOnce(&[GcSlot]) -> Result<(), Fault>,
    ) -> Result<bool, Fault> {
        let frame = body.values.as_deref().expect("component frame");
        let a = record.a() as usize;
        let b = record.b() as usize;
        let op = record.opcode();
        match op {
            Opcode::MakeEnum | Opcode::MakeTuple => {
                let Some(home) = frame.home(record.c() as usize) else {
                    return Ok(false);
                };
                self.construct_into(
                    frame,
                    home,
                    access.case,
                    [a, b],
                    needs_host_checks,
                    check_storage,
                )?;
                self.clear_args(body);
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
            Opcode::GetTupleFieldRef
            | Opcode::GetTupleFieldScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar => {
                if access.projected.is_none() {
                    return Ok(false);
                }
                self.project(frame, access, b)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

impl Execution<'_> {
    /// Pass a complete, untraced operand to the installed storage codec.
    /// The heap and the linked Buffer operation own validation, polling
    /// and publication, just as for a machine caller. Non-contiguous
    /// literals and managed element layouts use the boundary conversion.
    pub(super) fn transfer_storage(
        &mut self,
        current: CallFrame,
        body: &PreparedFunc,
        record: &PreparedInstruction,
        access: &Access,
    ) -> Result<bool, Fault> {
        let Some(run) = &access.scalars else {
            return Ok(false);
        };
        let matches = |layout, count: usize| run.len() == GroupLayout::Enum(layout).width() * count;
        let base = run.start;
        match record.dispatch {
            Dispatch::WideField => {
                let AggregateSite::WideField { offset, layout } =
                    body.aggregate_site(record.extension().bits())
                else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                if !matches(layout, 1) {
                    return Ok(false);
                }
                self.scratch
                    .registers(current)
                    .wide_field(self.heap, record, base, offset)?;
            }
            Dispatch::Word(Opcode::ArrayGetRef | Opcode::ArraySetRef) => {
                if !body
                    .array_transfer(record)
                    .wide()
                    .is_some_and(|layout| matches(layout, 1))
                {
                    return Ok(false);
                }
                self.scratch
                    .registers(current)
                    .wide_access(self.heap, record, base)?;
            }
            Dispatch::Word(Opcode::MakeArrayRef | Opcode::ArrayRepeatRef) => {
                let literal = record.opcode() == Opcode::MakeArrayRef;
                let count = if literal {
                    record.extension().bits()
                } else {
                    1
                };
                if !body
                    .array_storage(record.a())
                    .wide()
                    .is_some_and(|layout| matches(layout, count as usize))
                {
                    return Ok(false);
                }
                if literal {
                    self.make_array(current, record.a(), base, count, SlotBank::Scalar)?;
                } else {
                    self.repeat_wide(current, record, base)?;
                }
            }
            Dispatch::Word(Opcode::CallNative) => {
                let call = self.image.native_call(record.extension().function_target());
                let NativeInvoker::Buffer(buffer) = &call.invoker else {
                    return Ok(false);
                };
                if !buffer
                    .storage
                    .wide()
                    .is_some_and(|layout| matches(layout, 1))
                {
                    return Ok(false);
                }
                self.scratch.registers(current).wide_buffer(
                    self.heap,
                    *buffer,
                    [record.a() as usize, record.b() as usize, base as usize],
                    body.local_refs..body.bank_extents[0],
                    self.cancel,
                )?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
