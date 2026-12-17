//! Dispatch operations that can use the heap, a provider, or another frame.

use kagari_bytecode::word::{
    Opcode,
    formatting::BuiltinFormat,
    hashing::HashInput,
    read::{Dispatch, PreparedInstruction},
};
use kagari_exec::abi::representation::SlotBank;

use super::FrameEffect;
use crate::{
    code::{BodyIndex, ClosureTarget, PreparedFunc, aggregate::AggregateSite},
    heap::GcSlot,
    vm::{CallFrame, Execution, Fault, aggregate::TailAllocation, futures::Await},
};

impl Execution<'_> {
    /// External projection has already published its site in the frame.
    pub(in crate::vm) fn dispatch_effect(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
    ) -> Result<FrameEffect, Fault> {
        self.execute_effect(frame, body, body.record(frame.pc))
    }

    /// The caller publishes the executing site before handing off the record.
    #[inline(never)]
    pub(super) fn execute_effect(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> Result<FrameEffect, Fault> {
        let op = instruction.opcode();
        let ext = instruction.extension();
        #[cfg(test)]
        if op == Opcode::MakeEnum {
            self.scratch.general_enum_effects += 1;
        }
        let s = |slot: u32| frame.scalar_base as usize + slot as usize;
        let r = |slot: u32| frame.ref_base as usize + slot as usize;
        match op {
            Opcode::MakeArrayScalar | Opcode::MakeArrayRef => {
                let bank = if op == Opcode::MakeArrayScalar
                    || instruction.dispatch == Dispatch::GroupArray
                {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                };
                self.make_array(frame, instruction.a(), instruction.b(), ext.bits(), bank)?;
            }
            Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef => {
                self.repeat_array(frame, instruction)?;
            }
            Opcode::ArrayGetScalar | Opcode::ArraySetScalar => self
                .scratch
                .registers(frame)
                .array_access(self.heap, body, instruction)?,
            Opcode::ArrayGetRef => self.get_array_ref(frame, body, instruction)?,
            Opcode::ArraySetRef => self.set_array_ref(frame, body, instruction)?,
            Opcode::DisplayString => {
                self.display_string(frame, instruction.a(), instruction.b())?;
            }
            Opcode::FormatBuiltin => {
                self.format_builtin(
                    frame,
                    instruction.a(),
                    instruction.b(),
                    BuiltinFormat::decode(instruction.c()).expect("verified builtin format"),
                )?;
            }
            Opcode::HashValue => {
                self.hash_value(
                    frame,
                    instruction.a(),
                    instruction.b(),
                    HashInput::decode(instruction.c()).expect("verified compact hash mode"),
                )?;
            }
            Opcode::StringEq | Opcode::StringNotEq => {
                let left = self.scratch.refs[r(instruction.b())];
                let right = self.scratch.refs[r(instruction.c())];
                let equal = self.string_equal(left, right)?;
                self.scratch.scalars[s(instruction.a())] =
                    u64::from(equal == (op == Opcode::StringEq));
            }
            Opcode::IdentityEq | Opcode::IdentityNotEq => {
                let same =
                    self.scratch.refs[r(instruction.b())] == self.scratch.refs[r(instruction.c())];
                self.scratch.scalars[s(instruction.a())] =
                    u64::from(same == (op == Opcode::IdentityEq));
            }
            Opcode::StringPartsJoin => {
                self.join_strings(frame, instruction.a(), instruction.b(), instruction.c())?
            }
            Opcode::StrConcatN => {
                // The first allocation installs a temporary that must survive
                // the second poll even if the first did not need a collection.
                self.scratch
                    .frames
                    .last_mut()
                    .expect("concat frame")
                    .retire(body, &mut self.scratch.refs);
                self.concat_strings(
                    frame,
                    instruction.a(),
                    instruction.b(),
                    instruction.c(),
                    ext.bits(),
                )?;
            }
            Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef => {
                if !self.access_static(frame, op, instruction.index(), instruction.a(), false)? {
                    return Ok(FrameEffect::EnteredFrame);
                }
            }
            Opcode::MakeClosure => {
                self.make_closure(
                    frame,
                    instruction.c(),
                    [instruction.a(), instruction.b()],
                    ClosureTarget::decode(ext.function_target()),
                )?;
            }
            Opcode::MakeFuture => {
                self.make_future(
                    frame,
                    instruction.c(),
                    [instruction.a(), instruction.b()],
                    BodyIndex::new(ext.function_target()),
                )?;
            }
            Opcode::Await => {
                match self.await_value(
                    frame,
                    instruction.a(),
                    instruction.await_result().expect("verified Await result"),
                )? {
                    Await::Ready => {}
                    Await::Entered => {
                        return Ok(FrameEffect::EnteredFrame);
                    }
                    Await::Pending(pending) => {
                        return Ok(FrameEffect::Waiting(pending));
                    }
                }
            }
            Opcode::HostGetFieldScalar
            | Opcode::HostGetFieldRef
            | Opcode::HostSetFieldScalar
            | Opcode::HostSetFieldRef => {
                self.host_field(frame, op, instruction.a(), instruction.b(), ext.bits())?;
            }
            Opcode::MakeInterface => {
                let bank = if instruction.c() == 0 {
                    SlotBank::Ref
                } else {
                    SlotBank::Scalar
                };
                self.make_interface(frame, instruction.a(), instruction.b(), bank, ext.bits())?;
            }
            Opcode::UpcastInterface => {
                self.upcast_interface(frame, instruction.a(), instruction.b())?;
            }
            Opcode::MakeCellRef
            | Opcode::MakeCellScalar
            | Opcode::ReadCellRef
            | Opcode::ReadCellScalar
            | Opcode::WriteCellRef
            | Opcode::WriteCellScalar => {
                self.cell(frame, instruction)?;
            }
            Opcode::CallHelper => {
                self.check_cancel()?;
                self.call_helper(
                    frame,
                    BodyIndex::new(ext.function_target()),
                    [instruction.a(), instruction.b()],
                    instruction.direct_result().expect("verified helper result"),
                )?;
                return Ok(FrameEffect::EnteredFrame);
            }
            Opcode::CallNative => {
                let linked = self.image.native_call(ext.function_target());
                if instruction.dispatch == Dispatch::GroupBuffer {
                    self.scratch.registers(frame).group_buffer(
                        self.heap,
                        linked,
                        instruction,
                        body.local_refs,
                        self.cancel,
                    )?;
                } else {
                    self.call_native(frame, body, instruction, linked)?;
                }
            }
            Opcode::MakeRange => {
                self.make_range(
                    frame,
                    *instruction,
                    ext.range_kind().expect("verified Range shape"),
                )?;
            }
            Opcode::RangeBound => {
                let AggregateSite::RangeBound { kind, inline } = body.aggregate_site(ext.bits())
                else {
                    unreachable!("linked RangeBound shape");
                };
                self.range_bound(frame, *instruction, kind, inline)?;
            }
            Opcode::MakeStruct | Opcode::MakeEnum | Opcode::MakeTuple => {
                let slot = match body.aggregate_site(ext.bits()) {
                    AggregateSite::Mapped(storage) => self.construct_mapped(
                        frame,
                        [instruction.a(), instruction.b()],
                        body.epoch(),
                        &storage,
                    )?,
                    AggregateSite::DirectRef => {
                        let edge = self.scratch.refs[r(instruction.a())];
                        self.reject_host_storage(&[edge])?;
                        edge
                    }
                    AggregateSite::NestedEnum { tag, child } => {
                        let edge = self.scratch.refs[r(instruction.a())];
                        self.reject_host_storage(&[edge])?;
                        GcSlot::nested_enum(tag, child, edge)
                            .ok_or(Fault::InvalidAggregateLayout)?
                    }
                    AggregateSite::BoxEdge { tag } => {
                        self.poll_tail([1, 0])?;
                        let edge = self.scratch.refs[r(instruction.a())];
                        self.reject_host_storage(&[edge])?;
                        // SAFETY: staging holds the live edge. No collection
                        // intervenes before publication and outgoing cleanup.
                        unsafe { self.heap.alloc_edge(tag, edge) }?
                    }
                    AggregateSite::InlineEnum { tag, payload } => {
                        let payload = payload.then(|| self.scratch.scalars[s(instruction.b())]);
                        GcSlot::inline_enum(tag, payload).ok_or(Fault::InvalidAggregateLayout)?
                    }
                    AggregateSite::Construct { tag, counts } => {
                        let bases = [instruction.a(), instruction.b()];
                        let allocation = match op {
                            Opcode::MakeStruct => TailAllocation::Struct(body.epoch()),
                            Opcode::MakeTuple => TailAllocation::Tuple,
                            _ => TailAllocation::Ordinary(tag),
                        };
                        self.construct_tail(frame, bases, allocation, counts)?
                    }
                    _ => unreachable!("linked construction site"),
                };
                self.publish_tail(frame, instruction.c(), slot);
            }
            Opcode::GetStructFieldRef | Opcode::SetStructFieldRef
                if instruction.dispatch == Dispatch::WideField =>
            {
                let AggregateSite::WideField { offset, layout } = body.aggregate_site(ext.bits())
                else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                let receiver = self.scratch.refs[r(instruction.a())];
                let field = r(instruction.b());
                // SAFETY: verification proved the live owner and complete
                // field type, and mutability on writes. This frame's input
                // roots remain published if the reader needs a wrapper.
                unsafe {
                    if op == Opcode::GetStructFieldRef {
                        self.scratch.refs[field] = self.box_wide_field(receiver, offset, layout)?;
                    } else {
                        self.store_wide_field(receiver, offset, layout, self.scratch.refs[field])?;
                    }
                }
            }
            Opcode::GetEnumPayloadRef if instruction.flags_c() != 0 => {
                self.scratch
                    .registers(frame)
                    .project_enum_ref(body, instruction, self.heap)?;
            }
            Opcode::GetStructFieldScalar
            | Opcode::GetStructFieldRef
            | Opcode::GetTupleFieldScalar
            | Opcode::GetTupleFieldRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::EnumTag
            | Opcode::TestEnumVariant => {
                self.read_aggregate(
                    [frame.ref_base as usize, frame.scalar_base as usize],
                    instruction,
                )?;
            }
            Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef => {
                let site = AggregateSite::field(instruction);
                self.write_struct_field(
                    [frame.ref_base as usize, frame.scalar_base as usize],
                    instruction.a(),
                    instruction.b(),
                    site,
                )?;
            }
            _ => unreachable!("unsupported opcode rejected at compact link"),
        }
        Ok(FrameEffect::Continue)
    }
}
