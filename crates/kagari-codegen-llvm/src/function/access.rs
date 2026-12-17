//! Direct access to initialized object tails. The verified operation
//! owns storage eligibility. No interior address survives a callback.
use super::{Function, width};
use crate::{invalid, numeric::cast};
use kagari_codegen::{compact::guards::ArrayBounds, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    heap::{self, ArrayKind},
    jit::{FieldLayout, FieldShape, JitSlot, JitTrap, ScalarOperand, Transfer},
    layout::{
        storage::ArrayStorage,
        transport::{GroupLayout, ScalarGroup, WideEnum},
    },
};
use std::fmt::Write;

fn check_wide(layout: WideEnum, carriers: &[ValueType]) -> Result<(), BackendCompileError> {
    let expected = GroupLayout::Enum(layout)
        .types()
        .map(builtin_representation);
    if carriers != expected.as_slice() {
        return Err(invalid("inconsistent wide array element types"));
    }
    Ok(())
}

impl Function<'_> {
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

    pub(super) fn array_repeat(
        &mut self,
        pc: usize,
        storage: ArrayStorage,
        value: JitSlot,
        count: u32,
    ) -> Result<(), BackendCompileError> {
        let count = JitSlot::Scalar(count);
        if let Some(layout) = storage.wide() {
            match value {
                JitSlot::Group(pair @ ScalarGroup::Two(_), None) => {
                    // The helper reads consecutive scalar homes from the current
                    // frame. The SSA definitions themselves can be unrelated IDs.
                    check_wide(layout, self.group_types(pair)?)?;
                }
                JitSlot::Root(_) => {}
                _ => return Err(invalid("unexpected wide array repeat input")),
            }
        }
        self.local_effect(pc, &[value, count], JitSlot::Empty)
    }

    pub(super) fn array(
        &mut self,
        pc: usize,
        receiver: u32,
        index: u32,
        storage: ArrayStorage,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        if !transfer.matches_array(storage) {
            return Err(invalid("invalid managed array transfer"));
        }
        let kind = storage.physical();
        let base = self.load_root(receiver)?;
        let position = self.pack(index, &format!("%position{pc}"))?;
        let bounds = self.guards.bounds(pc);
        if bounds != ArrayBounds::InRange {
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
            "  %data{pc} = getelementptr i8, ptr {base}, i64 {}",
            heap::HEADER
        )
        .unwrap();
        if let Some(layout) = storage.wide() {
            return self.wide_array(pc, &position, layout, transfer);
        }
        writeln!(
            self.ir,
            "  %address{pc} = getelementptr i{}, ptr %data{pc}, i64 {position}",
            kind.width() * 8
        )
        .unwrap();
        match (storage.packed(), transfer) {
            (None, _) => self.transfer(pc, transfer, Some(kind)),
            (Some(layout), Transfer::ReadRoot(dst)) => self.load_packed(pc, layout, dst),
            (Some(layout), Transfer::WriteRoot(src)) => self.store_packed(pc, layout, src),
            _ => Err(invalid("packed enum requires root transfer")),
        }
    }

    // Only complete fixed arrays reach this operation. Code zero is
    // reserved for Buffer vacancy, so a valid stored code is tag + 1.
    fn wide_array(
        &mut self,
        pc: usize,
        position: &str,
        layout: WideEnum,
        transfer: Transfer,
    ) -> Result<(), BackendCompileError> {
        let (pair, read) = match transfer {
            Transfer::ReadGroup(ScalarGroup::Two(pair)) => (pair, true),
            Transfer::WriteGroup(ScalarGroup::Two(pair)) => (pair, false),
            _ => return Err(invalid("wide array requires a complete pair")),
        };
        let [tag, bits] = pair;
        check_wide(layout, &[self.carrier(tag)?, self.carrier(bits)?])?;
        // An LLVM integer's allocation size includes target alignment.
        // Index a byte array to retain the exact unaligned payload stride.
        writeln!(
            self.ir,
            "  %address{pc} = getelementptr [{} x i8], ptr %data{pc}, i64 {position}
  %codeaddr{pc} = getelementptr i8, ptr %address{pc}, i64 {}",
            ArrayKind::Wide.width(),
            size_of::<u64>()
        )
        .unwrap();
        if read {
            writeln!(
                self.ir,
                "  %code{pc} = load i8, ptr %codeaddr{pc}, align 1, !tbaa !14
  %ord{pc} = sub i8 %code{pc}, 1
  %v{tag} = zext i8 %ord{pc} to i64
  %v{bits} = load i64, ptr %address{pc}, align 1, !tbaa !14"
            )
            .unwrap();
        } else {
            writeln!(
                self.ir,
                "  %ord{pc} = trunc i64 %v{tag} to i8
  %code{pc} = add i8 %ord{pc}, 1
  store i64 %v{bits}, ptr %address{pc}, align 1, !tbaa !14
  store i8 %code{pc}, ptr %codeaddr{pc}, align 1, !tbaa !14"
            )
            .unwrap();
        }
        Ok(())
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
            Transfer::ReadGroup(ids) | Transfer::WriteGroup(ids) => {
                if element.is_some() {
                    return Err(invalid("group transfer requires a wide array or field"));
                }
                self.group_types(ids)?;
                // FieldLayout checked the entire span. A cell stores canonical
                // words, including the ordinal itself for enums. Every source
                // is an evaluated SSA value before the first infallible store.
                for (i, &id) in ids.as_slice().iter().enumerate() {
                    writeln!(
                        self.ir,
                        "  %field{pc}_{i} = getelementptr i64, ptr %address{pc}, i64 {i}"
                    )
                    .unwrap();
                    if matches!(transfer, Transfer::ReadGroup(_)) {
                        writeln!(
                            self.ir,
                            "  %raw{pc}_{i} = load i64, ptr %field{pc}_{i}, !tbaa !{tag}"
                        )
                        .unwrap();
                        self.unpack_word(id, format_args!("%raw{pc}_{i}"))?;
                    } else {
                        let value = self.pack(id, &format!("%raw{pc}_{i}"))?;
                        writeln!(
                            self.ir,
                            "  store i64 {value}, ptr %field{pc}_{i}, !tbaa !{tag}"
                        )
                        .unwrap();
                    }
                }
            }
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
