//! Immediate roots, including packed children and fixed array elements.
//! Unproved projections ask Runtime to diagnose a miss at the original PC.
use super::{Function, width};
use crate::{invalid, plan::Convention};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::{native_call::JIT_STATUS_INVALID_RUNTIME, representation::ValueType},
    heap,
    jit::{CallArgs, EnumOp, EnumPayload, JitSlot, TagStorage},
    layout::storage::{PackedEnum, SURROGATE_COUNT},
};
use std::fmt::{Display, Write};

impl Function<'_> {
    pub(super) fn enumeration(
        &mut self,
        pc: usize,
        dst: u32,
        op: EnumOp,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match op {
            EnumOp::Immediate { tag } => self.empty_variant(dst, tag),
            EnumOp::Construct { tag, payload } => {
                self.construct_variant(pc, dst, tag, payload, cancel)
            }
            EnumOp::PairTag {
                receiver, expected, ..
            } => {
                if self.carrier(receiver)? != ValueType::U64 {
                    return Err(invalid("invalid scalar enum tag"));
                }
                self.read_tag(dst, format_args!("%v{receiver}"), expected)
            }
            EnumOp::Tag {
                receiver,
                storage: TagStorage::Immediate,
                expected,
            } => {
                self.immediate_tag(pc, receiver)?;
                self.read_tag(dst, format_args!("%tag{pc}"), expected)
            }
            EnumOp::PairPayload {
                offset,
                receiver,
                payload,
                tag,
            } => self.pair_payload(pc, dst, receiver, payload, tag, offset),
            EnumOp::GroupRoot {
                receiver,
                payload,
                tag,
            } => {
                self.select_group(pc, receiver, JitSlot::Root(payload), tag)?;
                let value = self.load_root(payload)?;
                self.define_root(dst, &value)
            }
            EnumOp::Nested {
                receiver,
                tag,
                child,
            } => {
                self.project_payload(pc, receiver, tag)?;
                // Restore the gap in a direct Char interval before decoding.
                if let Some(start) = child.rank_gap() {
                    writeln!(
                        self.ir,
                        "  %aftergap{pc} = icmp uge i64 %payload{pc}, {start}
  %gap{pc} = select i1 %aftergap{pc}, i64 {SURROGATE_COUNT}, i64 0
  %ord{pc} = add i64 %payload{pc}, %gap{pc}"
                    )
                    .unwrap();
                } else {
                    writeln!(self.ir, "  %ord{pc} = add i64 %payload{pc}, 0").unwrap();
                }
                self.decode_ordinal(pc, child, dst)
            }
            EnumOp::Scalar { receiver, tag } => {
                self.project_payload(pc, receiver, tag)?;
                self.unpack_word(dst, format_args!("%payload{pc}"))
            }
            _ => Err(BackendCompileError::unsupported("LLVM enum representation")),
        }
    }

    fn empty_variant(&mut self, dst: u32, tag: u16) -> Result<(), BackendCompileError> {
        let prefix = heap::INLINE | (usize::from(tag) << heap::TAG_SHIFT);
        self.define_root(dst, &format!("inttoptr (i64 {prefix} to ptr)"))
    }

    fn construct_variant(
        &mut self,
        pc: usize,
        dst: u32,
        tag: u16,
        payload: EnumPayload,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        // A physical frame can hold earlier partial staging. Every
        // constructor consumes that whole window, including empty variants.
        let window = self.convention == Convention::Unbound && self.body.outgoing_refs != 0;
        let prefix = heap::INLINE | (usize::from(tag) << heap::TAG_SHIFT);
        let value = match payload {
            EnumPayload::Empty if window => {
                return self.window_effect(pc, CallArgs::default(), cancel);
            }
            EnumPayload::Empty => return self.empty_variant(dst, tag),
            EnumPayload::Scalar(scalars) => {
                let &[id] = self.arguments(scalars)? else {
                    return Err(invalid("expected one scalar enum payload"));
                };
                if window {
                    return self.window_effect(
                        pc,
                        CallArgs {
                            scalars,
                            ..Default::default()
                        },
                        cancel,
                    );
                }
                self.pack(id, &format!("%scalar{dst}"))?
            }
            EnumPayload::Nested { args, child } => {
                if args.roots != 1 || args.scalars.count != 0 {
                    return Err(invalid("expected one nested enum input"));
                }
                let &src = self
                    .body
                    .ssa
                    .operands
                    .get(args.scalars.first as usize)
                    .ok_or_else(|| invalid("missing nested enum input"))?;
                if window {
                    return self.window_effect(pc, args, cancel);
                }
                // Entry keeps the evaluated root in SSA. No physical staging
                // is available or required in this convention.
                if !args.deferred {
                    return Err(invalid("unavailable nested enum window"));
                }
                self.encode_ordinal(pc, child, src)?;
                if let Some(start) = child.rank_gap() {
                    writeln!(
                        self.ir,
                        "  %aftergap{pc} = icmp uge i64 %ord{pc}, {}
  %gap{pc} = select i1 %aftergap{pc}, i64 {SURROGATE_COUNT}, i64 0
  %rank{pc} = sub i64 %ord{pc}, %gap{pc}",
                        start + SURROGATE_COUNT
                    )
                    .unwrap();
                    format!("%rank{pc}")
                } else {
                    format!("%ord{pc}")
                }
            }
            EnumPayload::Root(_) => {
                return Err(BackendCompileError::unsupported("LLVM direct enum"));
            }
        };
        // Every valid payload fits the signed 33-bit field, including
        // a zero rank which still sets the presence bit.
        writeln!(
            self.ir,
            "  %upper{dst} = shl i64 {value}, {}
  %variant{dst} = or i64 %upper{dst}, {}
  %immediate{dst} = inttoptr i64 %variant{dst} to ptr",
            heap::PAYLOAD_SHIFT,
            prefix | heap::HAS_PAYLOAD
        )
        .unwrap();
        self.define_root(dst, &format!("%immediate{dst}"))
    }

    fn immediate_tag(&mut self, pc: usize, receiver: u32) -> Result<(), BackendCompileError> {
        let value = self.load_root(receiver)?;
        writeln!(
            self.ir,
            "  %receiverbits{pc} = ptrtoint ptr {value} to i64
  %shifted{pc} = lshr i64 %receiverbits{pc}, {}
  %tag{pc} = and i64 %shifted{pc}, {}",
            heap::TAG_SHIFT,
            u16::MAX
        )
        .unwrap();
        Ok(())
    }

    fn read_tag(
        &mut self,
        dst: u32,
        ordinal: impl Display,
        expected: Option<u16>,
    ) -> Result<(), BackendCompileError> {
        match (expected, self.carrier(dst)?) {
            (Some(tag), ValueType::Bool) => {
                writeln!(self.ir, "  %v{dst} = icmp eq i64 {ordinal}, {tag}").unwrap();
            }
            (None, ValueType::I64) => {
                writeln!(self.ir, "  %v{dst} = add i64 {ordinal}, 0").unwrap();
            }
            _ => return Err(invalid("invalid scalar enum tag destination")),
        }
        Ok(())
    }

    fn project_payload(
        &mut self,
        pc: usize,
        receiver: u32,
        tag: u16,
    ) -> Result<(), BackendCompileError> {
        self.immediate_tag(pc, receiver)?;
        self.select_payload(
            pc,
            format_args!("%tag{pc}"),
            tag,
            &[JitSlot::Root(receiver)],
        )?;
        writeln!(
            self.ir,
            "  %payload{pc} = ashr i64 %receiverbits{pc}, {}",
            heap::PAYLOAD_SHIFT
        )
        .unwrap();
        Ok(())
    }

    fn pair_payload(
        &mut self,
        pc: usize,
        dst: u32,
        receiver: u32,
        payload: u32,
        tag: u16,
        offset: u16,
    ) -> Result<(), BackendCompileError> {
        if !matches!(offset, 1 | 2)
            || self.scalar_home(receiver)?.checked_add(offset) != Some(self.scalar_home(payload)?)
        {
            return Err(invalid("invalid group payload home"));
        }
        let ty = self.carrier(payload)?;
        if !matches!(ty, ValueType::I32 | ValueType::I64 | ValueType::U64)
            || self.carrier(dst)? != ty
        {
            return Err(invalid("invalid scalar enum payload destination"));
        }
        let bits = width(ty)?;
        self.select_group(pc, receiver, JitSlot::Scalar(payload), tag)?;
        writeln!(self.ir, "  %v{dst} = add i{bits} %v{payload}, 0").unwrap();
        Ok(())
    }

    fn select_group(
        &mut self,
        pc: usize,
        receiver: u32,
        payload: JitSlot,
        tag: u16,
    ) -> Result<(), BackendCompileError> {
        if self.carrier(receiver)? != ValueType::U64 {
            return Err(invalid("invalid grouped enum tag"));
        }
        self.select_payload(
            pc,
            format_args!("%v{receiver}"),
            tag,
            &[JitSlot::Scalar(receiver), payload],
        )
    }

    fn select_payload(
        &mut self,
        pc: usize,
        ordinal: impl Display,
        tag: u16,
        inputs: &[JitSlot],
    ) -> Result<(), BackendCompileError> {
        if !self.guards.selected(pc) {
            writeln!(
                self.ir,
                "  %selected{pc} = icmp eq i64 {ordinal}, {tag}
  br i1 %selected{pc}, label %active{pc}, label %inactive{pc}
inactive{pc}:"
            )
            .unwrap();
            // Runtime diagnoses the inactive variant at the original PC.
            // A successful callback would contradict that same tag check.
            self.local_effect(pc, inputs, JitSlot::Empty)?;
            writeln!(
                self.ir,
                "  ret i32 {JIT_STATUS_INVALID_RUNTIME}\nactive{pc}:"
            )
            .unwrap();
        }
        Ok(())
    }

    // Fixed arrays reserve zero for a vacancy, unlike nested ranks.
    pub(super) fn load_packed(
        &mut self,
        pc: usize,
        layout: PackedEnum,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let width = layout.kind().width() * 8;
        writeln!(
            self.ir,
            "  %raw{pc} = load i{width}, ptr %address{pc}, !tbaa !14
  %code{pc} = zext i{width} %raw{pc} to i64
  %ord{pc} = sub i64 %code{pc}, 1"
        )
        .unwrap();
        self.decode_ordinal(pc, layout, dst)
    }

    fn decode_ordinal(
        &mut self,
        pc: usize,
        layout: PackedEnum,
        dst: u32,
    ) -> Result<(), BackendCompileError> {
        let tag_shift = heap::TAG_SHIFT;
        let payload_shift = heap::PAYLOAD_SHIFT;
        // Each ordinal after the payload moves by its extra codes.
        // Unsigned subtraction also excludes all earlier ordinals
        // from the payload interval. The unselected arm may wrap.
        let ordinal = if let Some((tag, domain)) = layout.payload() {
            let extra = domain.max_bits();
            let prefix = heap::INLINE | heap::HAS_PAYLOAD | (usize::from(tag) << tag_shift);
            writeln!(
                self.ir,
                "  %distance{pc} = sub i64 %ord{pc}, {tag}
  %present{pc} = icmp ule i64 %distance{pc}, {extra}
  %high{pc} = shl i64 %distance{pc}, {payload_shift}
  %full{pc} = or i64 %high{pc}, {prefix}
  %before{pc} = icmp ult i64 %ord{pc}, {tag}
  %adjusted{pc} = sub i64 %ord{pc}, {extra}
  %ordinal{pc} = select i1 %before{pc}, i64 %ord{pc}, i64 %adjusted{pc}"
            )
            .unwrap();
            format!("%ordinal{pc}")
        } else {
            format!("%ord{pc}")
        };
        writeln!(
            self.ir,
            "  %tagbits{pc} = shl i64 {ordinal}, {tag_shift}
  %empty{pc} = or i64 %tagbits{pc}, {}",
            heap::INLINE,
        )
        .unwrap();
        let word = if layout.payload().is_some() {
            writeln!(
                self.ir,
                "  %immediateword{pc} = select i1 %present{pc}, i64 %full{pc}, i64 %empty{pc}"
            )
            .unwrap();
            format!("%immediateword{pc}")
        } else {
            format!("%empty{pc}")
        };
        writeln!(self.ir, "  %child{pc} = inttoptr i64 {word} to ptr").unwrap();
        self.define_root(dst, &format!("%child{pc}"))
    }

    pub(super) fn store_packed(
        &mut self,
        pc: usize,
        layout: PackedEnum,
        src: u32,
    ) -> Result<(), BackendCompileError> {
        let width = layout.kind().width() * 8;
        self.encode_ordinal(pc, layout, src)?;
        writeln!(
            self.ir,
            "  %code{pc} = add i64 %ord{pc}, 1
  %raw{pc} = trunc i64 %code{pc} to i{width}
  store i{width} %raw{pc}, ptr %address{pc}, !tbaa !14"
        )
        .unwrap();
        Ok(())
    }

    fn encode_ordinal(
        &mut self,
        pc: usize,
        layout: PackedEnum,
        src: u32,
    ) -> Result<(), BackendCompileError> {
        self.immediate_tag(pc, src)?;
        // Empty variants have zero high bits and the payload is unsigned.
        if let Some((tag, domain)) = layout.payload() {
            writeln!(
                self.ir,
                "  %high{pc} = lshr i64 %receiverbits{pc}, {}
  %after{pc} = icmp ugt i64 %tag{pc}, {tag}
  %extra{pc} = select i1 %after{pc}, i64 {}, i64 %high{pc}
  %ord{pc} = add i64 %tag{pc}, %extra{pc}",
                heap::PAYLOAD_SHIFT,
                domain.max_bits()
            )
            .unwrap();
        } else {
            writeln!(self.ir, "  %ord{pc} = add i64 %tag{pc}, 0").unwrap();
        }
        Ok(())
    }
}
