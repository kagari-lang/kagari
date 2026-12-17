//! Direct access to grouped enums and initialized object tails. The verified operation
//! owns storage eligibility. No interior address survives a callback.
use super::{Function, width};
use crate::{invalid, numeric::cast, plan::Convention};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::{native_call::JIT_STATUS_INVALID_RUNTIME, representation::ValueType},
    heap::{self, ArrayKind},
    jit::{
        ArrayBounds, CallArgs, FieldLayout, FieldShape, JitSlot, JitTrap, ScalarOperand,
        ScalarSnapshot, Transfer,
    },
};
use std::fmt::Write;

impl Function<'_> {
    pub(super) fn scalar_variant(
        &mut self,
        pc: usize,
        dst: u32,
        tag: u16,
        args: ScalarSnapshot,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let &[id] = self.arguments(args)? else {
            return Err(invalid("expected one scalar enum payload"));
        };
        if self.convention == Convention::Unbound && self.body.outgoing_refs != 0 {
            // A physical frame may hold earlier staged roots. The original
            // constructor effect consumes the entire window, not just its input.
            return self.window_effect(
                pc,
                CallArgs {
                    scalars: args,
                    ..Default::default()
                },
                cancel,
            );
        }
        // The verified constructor restricts the canonical word to the
        // signed 33-bit payload range. Even zero is a present payload.
        let value = self.pack(id, &format!("%scalar{dst}"))?;
        let prefix = heap::INLINE | heap::HAS_PAYLOAD | (usize::from(tag) << heap::TAG_SHIFT);
        writeln!(
            self.ir,
            "  %upper{dst} = shl i64 {value}, {}
  %variant{dst} = or i64 %upper{dst}, {prefix}
  %immediate{dst} = inttoptr i64 %variant{dst} to ptr",
            heap::PAYLOAD_SHIFT
        )
        .unwrap();
        self.define_root(dst, &format!("%immediate{dst}"))
    }

    pub(super) fn pair_tag(
        &mut self,
        dst: u32,
        receiver: u32,
        expected: Option<u16>,
    ) -> Result<(), BackendCompileError> {
        if self.carrier(receiver)? != ValueType::U64 {
            return Err(invalid("invalid scalar enum tag"));
        }
        match (expected, self.carrier(dst)?) {
            (Some(tag), ValueType::Bool) => {
                writeln!(self.ir, "  %v{dst} = icmp eq i64 %v{receiver}, {tag}").unwrap();
            }
            (None, ValueType::I64) => {
                writeln!(self.ir, "  %v{dst} = add i64 %v{receiver}, 0").unwrap();
            }
            _ => return Err(invalid("invalid scalar enum tag destination")),
        }
        Ok(())
    }

    pub(super) fn pair_payload(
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
        self.select_payload(pc, receiver, JitSlot::Scalar(payload), tag)?;
        writeln!(self.ir, "  %v{dst} = add i{bits} %v{payload}, 0").unwrap();
        Ok(())
    }

    pub(super) fn select_payload(
        &mut self,
        pc: usize,
        receiver: u32,
        payload: JitSlot,
        tag: u16,
    ) -> Result<(), BackendCompileError> {
        if self.carrier(receiver)? != ValueType::U64 {
            return Err(invalid("invalid grouped enum tag"));
        }
        if !self.guards.selected(pc) {
            writeln!(
                self.ir,
                "  %selected{pc} = icmp eq i64 %v{receiver}, {tag}
  br i1 %selected{pc}, label %active{pc}, label %inactive{pc}
inactive{pc}:"
            )
            .unwrap();
            // Runtime diagnoses the inactive variant at the original PC.
            // A successful callback would contradict that same tag check.
            self.local_effect(pc, &[JitSlot::Scalar(receiver), payload], JitSlot::Empty)?;
            writeln!(
                self.ir,
                "  ret i32 {JIT_STATUS_INVALID_RUNTIME}\nactive{pc}:"
            )
            .unwrap();
        }
        Ok(())
    }

    pub(super) fn field(
        &mut self,
        pc: usize,
        receiver: u32,
        layout: FieldLayout,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        let word = layout
            .word(transfer)
            .ok_or_else(|| invalid("invalid managed field transfer"))?;
        if matches!(layout.shape, FieldShape::Variant(_)) {
            return Err(BackendCompileError::unsupported("LLVM variant field guard"));
        }
        let base = self.load_root(receiver)?;
        let offset = heap::HEADER + word * 8;
        writeln!(
            self.ir,
            "  %address{pc} = getelementptr i8, ptr {base}, i64 {offset}"
        )
        .unwrap();
        self.transfer(pc, transfer, None)
    }

    pub(super) fn array(
        &mut self,
        pc: usize,
        receiver: u32,
        index: u32,
        kind: ArrayKind,
        transfer: Transfer,
        bounds: ArrayBounds,
    ) -> Result<(), BackendCompileError> {
        if !transfer.matches_array(kind) {
            return Err(invalid("invalid managed array transfer"));
        }
        let base = self.load_root(receiver)?;
        let position = self.pack(index, &format!("%position{pc}"))?;
        if bounds != ArrayBounds::InRange && !self.guards.in_range(pc) {
            let limit = if let ArrayBounds::Exact(count) = bounds {
                count.to_string()
            } else if let Some(&length) = self.lengths.get(&receiver) {
                match length {
                    ScalarOperand::Slot(id) => self.pack(id, &format!("%limit{pc}"))?,
                    ScalarOperand::Immediate(n) => n.to_string(),
                }
            } else {
                writeln!(
                    self.ir,
                    "  %aux{pc} = getelementptr i8, ptr {base}, i64 {}
  %length{pc} = load i32, ptr %aux{pc}, !tbaa !11
  %limit{pc} = zext i32 %length{pc} to i64",
                    heap::AUX
                )
                .unwrap();
                format!("%limit{pc}")
            };
            writeln!(self.ir, "  %outside{pc} = icmp uge i64 {position}, {limit}").unwrap();
            self.guard("outside", pc, JitTrap::ArrayIndexOutOfBounds, pc)?;
        }
        // Even a zero-sized element has to pass the full-width check.
        if kind == ArrayKind::Unit {
            if let Transfer::ReadScalar(dst) = transfer {
                writeln!(self.ir, "  %v{dst} = add i1 0, 0").unwrap();
            }
            return Ok(());
        }
        writeln!(
            self.ir,
            "  %data{pc} = getelementptr i8, ptr {base}, i64 {}
  %address{pc} = getelementptr i{}, ptr %data{pc}, i64 {position}",
            heap::HEADER,
            kind.width() * 8
        )
        .unwrap();
        self.transfer(pc, transfer, Some(kind))
    }

    /// Fields use canonical words. Arrays use their packed element type.
    fn transfer(
        &mut self,
        pc: usize,
        transfer: Transfer,
        element: Option<ArrayKind>,
    ) -> Result<(), BackendCompileError> {
        // One heap allocation has one physical tail kind. Its length
        // never overlaps payload. Aliases of a field or element keep the
        // same tag, independently of the receiver's identity or access.
        let tag = match element {
            None => 12,
            Some(ArrayKind::Ref) => 13,
            Some(_) => 14,
        };
        let bits = element.map_or(64, |kind| kind.width() as u32 * 8);
        match transfer {
            Transfer::ReadRoot(dst) => {
                writeln!(
                    self.ir,
                    "  %child{pc} = load ptr, ptr %address{pc}, !tbaa !{tag}"
                )
                .unwrap();
                self.define_root(dst, &format!("%child{pc}"))?;
            }
            Transfer::WriteRoot(src) => {
                let value = self.load_root(src)?;
                writeln!(
                    self.ir,
                    "  store ptr {value}, ptr %address{pc}, !tbaa !{tag}"
                )
                .unwrap();
            }
            Transfer::ReadScalar(dst) => {
                let carrier = width(self.carrier(dst)?)?;
                writeln!(
                    self.ir,
                    "  %raw{pc} = load i{bits}, ptr %address{pc}, !tbaa !{tag}"
                )
                .unwrap();
                cast(
                    self.ir,
                    &format!("%v{dst}"),
                    &format!("%raw{pc}"),
                    bits,
                    carrier,
                    element.is_some_and(ArrayKind::signed),
                );
            }
            Transfer::WriteScalar(src) => {
                let value = if element.is_some() {
                    let carrier = width(self.carrier(src)?)?;
                    let value = format!("%raw{pc}");
                    cast(self.ir, &value, &format!("%v{src}"), carrier, bits, false);
                    value
                } else {
                    self.pack(src, &format!("%raw{pc}"))?
                };
                writeln!(
                    self.ir,
                    "  store i{bits} {value}, ptr %address{pc}, !tbaa !{tag}"
                )
                .unwrap();
            }
        }
        Ok(())
    }
}
