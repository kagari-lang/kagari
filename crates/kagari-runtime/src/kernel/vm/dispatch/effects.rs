//! Dispatch operations that can use the heap, a provider, or another frame.

use kagari_bytecode::compact::{
    program::SlotBank,
    word::{Opcode, formatting::BuiltinFormat, hashing::HashInput, read::InstructionWords},
};

use super::FrameEffect;
use crate::kernel::{
    code::{BodyIndex, ClosureTarget, CodeLease, PreparedFunc, aggregate::AggregateSite},
    vm::{
        CallFrame, Execution, Fault, aggregate::TailAllocation, futures::Await,
        interfaces::InterfaceDispatch,
    },
};

impl Execution<'_> {
    #[inline(never)]
    pub(super) fn dispatch_effect(
        &mut self,
        frame: CallFrame,
        lease: &CodeLease,
        body: &PreparedFunc,
        instruction: InstructionWords,
    ) -> Result<FrameEffect, Fault> {
        self.advance(frame.word_pc());
        let op = instruction.opcode;
        let lanes = instruction.lanes;
        let ext = instruction.extension();
        let s = |slot: u32| frame.scalar_base as usize + slot as usize;
        let r = |slot: u32| frame.ref_base as usize + slot as usize;
        match op {
            Opcode::MakeArrayScalar | Opcode::MakeArrayRef => {
                let bank = if op == Opcode::MakeArrayScalar {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                };
                self.make_array(frame, lanes.a(), lanes.b(), ext.bits(), bank)?;
            }
            Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef => {
                let bank = if op == Opcode::ArrayRepeatScalar {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                };
                self.repeat_array(frame, lanes.a(), lanes.b(), lanes.c(), bank)?;
            }
            Opcode::ArrayGetScalar
            | Opcode::ArrayGetRef
            | Opcode::ArraySetScalar
            | Opcode::ArraySetRef => {
                self.array_access(frame, op, lanes.a(), lanes.b(), lanes.c())?
            }
            Opcode::DisplayString => {
                self.display_string(frame, lanes.a(), lanes.b())?;
            }
            Opcode::FormatBuiltin => {
                self.format_builtin(
                    frame,
                    lanes.a(),
                    lanes.b(),
                    BuiltinFormat::decode(lanes.c()).expect("verified builtin format"),
                )?;
            }
            Opcode::HashValue => {
                self.hash_value(
                    frame,
                    lanes.a(),
                    lanes.b(),
                    HashInput::decode(lanes.c()).expect("verified compact hash mode"),
                )?;
            }
            Opcode::StringEq | Opcode::StringNotEq => {
                let left = self.scratch.refs[r(lanes.b())];
                let right = self.scratch.refs[r(lanes.c())];
                let equal = self.string_equal(left, right)?;
                self.scratch.scalars[s(lanes.a())] = u64::from(equal == (op == Opcode::StringEq));
            }
            Opcode::IdentityEq | Opcode::IdentityNotEq => {
                let same = self.scratch.refs[r(lanes.b())] == self.scratch.refs[r(lanes.c())];
                self.scratch.scalars[s(lanes.a())] = u64::from(same == (op == Opcode::IdentityEq));
            }
            Opcode::StringPartsJoin => self.join_strings(frame, lanes.a(), lanes.b(), lanes.c())?,
            Opcode::StrConcatN => {
                self.concat_strings(frame, lanes.a(), lanes.b(), lanes.c(), ext.bits())?;
            }
            Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef => {
                if !self.access_static(frame, op, instruction.index(), lanes.a())? {
                    return Ok(FrameEffect::EnteredInitializer);
                }
            }
            Opcode::MakeClosure => {
                self.make_closure(
                    frame,
                    lanes.c(),
                    [lanes.a(), lanes.b()],
                    ClosureTarget::decode(ext.function_target()),
                )?;
            }
            Opcode::MakeFuture => {
                self.make_future(
                    frame,
                    lanes.c(),
                    [lanes.a(), lanes.b()],
                    BodyIndex::new(ext.function_target()),
                )?;
            }
            Opcode::Await => {
                match self.await_value(
                    frame,
                    lanes.a(),
                    lanes.await_result().expect("verified Await result"),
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
                self.host_field(frame, op, lanes.a(), lanes.b(), ext.bits())?;
            }
            Opcode::CallClosure => {
                self.poll()?;
                self.call_closure(
                    frame,
                    lanes.a(),
                    [lanes.b(), lanes.c()],
                    ext.closure_result().expect("verified closure result"),
                )?;
                return Ok(FrameEffect::EnteredFrame);
            }
            Opcode::MakeInterface => {
                let bank = if lanes.c() == 0 {
                    SlotBank::Ref
                } else {
                    SlotBank::Scalar
                };
                self.make_interface(frame, lanes.a(), lanes.b(), bank, ext.bits())?;
            }
            Opcode::UpcastInterface => {
                self.upcast_interface(frame, lanes.a(), lanes.b())?;
            }
            Opcode::CallInterface => {
                self.poll()?;
                if let InterfaceDispatch::EnteredScript = self.call_interface(
                    frame,
                    lanes.a(),
                    ext.interface_contract(),
                    [lanes.b(), lanes.c()],
                    ext.interface_result().expect("verified interface result"),
                )? {
                    return Ok(FrameEffect::EnteredFrame);
                }
            }
            Opcode::MakeCellRef
            | Opcode::MakeCellScalar
            | Opcode::ReadCellRef
            | Opcode::ReadCellScalar
            | Opcode::WriteCellRef
            | Opcode::WriteCellScalar => {
                self.cell(frame, op, lanes.a(), lanes.b())?;
            }
            Opcode::CallHelper => {
                self.poll()?;
                self.call_helper(
                    frame,
                    BodyIndex::new(ext.function_target()),
                    [lanes.a(), lanes.b()],
                    ext.direct_result(lanes).expect("verified helper result"),
                )?;
                return Ok(FrameEffect::EnteredFrame);
            }
            Opcode::CallNative => {
                self.call_native(frame, instruction)?;
            }
            Opcode::MakeRange => {
                self.make_range(
                    frame,
                    lanes,
                    ext.range_kind().expect("verified Range shape"),
                )?;
            }
            Opcode::RangeBound => {
                self.range_bound(
                    frame,
                    lanes,
                    ext.range_kind().expect("linked RangeBound shape"),
                )?;
            }
            Opcode::MakeStruct | Opcode::MakeEnum | Opcode::MakeResultErr | Opcode::MakeTuple => {
                let AggregateSite::Construct { tag, counts } = body.aggregate_site(ext.bits())
                else {
                    unreachable!("linked construction site");
                };
                let bases = [lanes.a(), lanes.b()];
                if op == Opcode::MakeResultErr {
                    self.make_result_err(frame, lanes.c(), bases, tag, counts)?;
                } else {
                    let allocation = match op {
                        Opcode::MakeStruct => TailAllocation::Struct(lease.epoch()),
                        Opcode::MakeTuple => TailAllocation::Tuple,
                        _ => TailAllocation::Ordinary(tag),
                    };
                    self.construct_tail(frame, lanes.c(), bases, allocation, counts)?;
                }
            }
            Opcode::MakeErrResidual | Opcode::ForwardErrOrigin => {
                // The sealed site has already authenticated the reserved
                // import and exact types. This does not dispatch a native.
                self.forward_error_trace(
                    r(lanes.a()),
                    self.scratch.refs[r(lanes.b())],
                    self.scratch.refs[r(lanes.c())],
                )?;
            }
            Opcode::GetStructFieldScalar
            | Opcode::GetStructFieldRef
            | Opcode::GetTupleFieldScalar
            | Opcode::GetTupleFieldRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::EnumTag
            | Opcode::TestEnumVariant => {
                let site = body.aggregate_site(ext.bits());
                self.read_aggregate(frame, lanes.a(), lanes.b(), site)?;
            }
            Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef => {
                let site = body.aggregate_site(ext.bits());
                self.write_struct_field(frame, lanes.a(), lanes.b(), site)?;
            }
            _ => unreachable!("unsupported opcode rejected at compact link"),
        }
        Ok(FrameEffect::Continue)
    }
}
