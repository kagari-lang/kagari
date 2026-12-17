//! Exact enum carriers. Only boxed constructors need allocation and a poll.
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    heap,
    jit::{CallArgs, EnumOp, EnumPayload, TagStorage},
    layout::storage::{PackedEnum, SURROGATE_COUNT},
};

use super::BodyLowering;
use crate::{internal_error, jit::compact::lower::flow::EnumValue};

impl BodyLowering<'_> {
    pub(in crate::jit::compact::lower) fn enumeration(
        &mut self,
        pc: usize,
        dst: u32,
        op: EnumOp,
    ) -> Result<(), BackendCompileError> {
        let (miss, inputs, output) = match op {
            // The ordinal and payload are scalar SSA values even on targets
            // where direct inspection of managed storage is unavailable.
            EnumOp::PairTag {
                receiver, expected, ..
            } => {
                let ordinal = self.read_as(receiver, ValueType::U64)?;
                if let Some(tag) = expected {
                    let matches =
                        self.builder
                            .ins()
                            .icmp_imm_u(IntCC::Equal, ordinal, i64::from(tag));
                    return self.write(dst, ValueType::Bool, matches);
                }
                return self.write(dst, ValueType::I64, ordinal);
            }
            EnumOp::PairPayload {
                receiver,
                payload,
                tag,
                ..
            }
            | EnumOp::GroupRoot {
                receiver,
                payload,
                tag,
            } => {
                let home = self.flow.scalar_home(receiver)?;
                if self.flow.body.slots[usize::from(home)] != ValueType::U64 {
                    return Err(internal_error("invalid group tag type"));
                }
                let miss =
                    (!self.operation_plan().summary.guards.selected(pc)).then(|| self.miss_block());
                if let Some(miss) = miss {
                    let ordinal = self.read_as(receiver, ValueType::U64)?;
                    let valid =
                        self.builder
                            .ins()
                            .icmp_imm_u(IntCC::Equal, ordinal, i64::from(tag));
                    self.require(valid, miss);
                }
                if let EnumOp::PairPayload { offset, .. } = op {
                    if !matches!(offset, 1 | 2)
                        || home.checked_add(offset) != Some(self.flow.scalar_home(payload)?)
                    {
                        return Err(internal_error("invalid group payload home"));
                    }
                    let (ty, value) = self.read(payload)?;
                    if !matches!(ty, ValueType::I32 | ValueType::I64 | ValueType::U64) {
                        return Err(internal_error("non-integer group payload"));
                    }
                    self.write(dst, ty, value)?;
                    (miss, [Some(receiver), Some(payload)], Some(dst))
                } else {
                    // The root may be vacant on other variants. No earlier
                    // object admission can follow this guarded projection.
                    let word = self.load_root(payload)?;
                    self.store_root(dst, word)?;
                    (miss, [Some(receiver), None], None)
                }
            }
            EnumOp::Immediate { tag } => {
                let value = self.builder.ins().iconst(self.pointer, empty_variant(tag));
                return self.store_root(dst, value);
            }
            EnumOp::Construct { payload, .. } if !self.plan.direct_heap => {
                self.prepare_outgoing()?;
                match payload {
                    EnumPayload::Scalar(scalars) => self.consumer_inputs(scalars)?,
                    EnumPayload::Root(args) | EnumPayload::Nested { args, .. } => {
                        self.stage_sources(args)?
                    }
                    EnumPayload::Empty => {}
                }
                return self.effect(pc, [None; 2], None);
            }
            EnumOp::Direct { .. }
            | EnumOp::Nested { .. }
            | EnumOp::Scalar { .. }
            | EnumOp::Tag { .. }
                if !self.plan.direct_heap =>
            {
                self.prepare_outgoing()?;
                let output =
                    matches!(op, EnumOp::Scalar { .. } | EnumOp::Tag { .. }).then_some(dst);
                return self.effect(pc, [None; 2], output);
            }
            EnumOp::Construct { tag, payload } => {
                let word = self.construct_variant(dst, tag, payload)?;
                self.store_root(dst, word)?;
                self.retire_staged()?;
                return Ok(());
            }
            EnumOp::Tag {
                receiver,
                storage,
                expected,
            } => {
                if let Some((condition, _)) = self.flow.pending_branch {
                    debug_assert_eq!(condition, dst);
                    let yes = self.builder.ins().iconst(types::I8, 1);
                    return self.write(dst, ValueType::Bool, yes);
                }
                if let Some(expected) = expected
                    && let Some(&EnumValue::Loaded { layout, code }) =
                        self.flow.enums.get(&receiver)
                {
                    let selected = if let Some((tag, domain)) = layout.payload()
                        && tag == expected
                    {
                        self.in_payload(code, layout.variants(), tag, i64::from(domain.max_bits()))
                    } else {
                        let raw = layout
                            .encode(expected, None)
                            .ok_or_else(|| internal_error("invalid packed discriminant"))?;
                        self.builder
                            .ins()
                            .icmp_imm_u(IntCC::Equal, code, raw as i64)
                    };
                    return self.write(dst, ValueType::Bool, selected);
                }
                let word = self.load_root(receiver)?;
                if let Some(tag) = expected {
                    let matches = self.has_tag(word, storage, tag);
                    return self.write(dst, ValueType::Bool, matches);
                }
                let ordinal = self.enum_tag(word, storage);
                return self.write(dst, ValueType::I64, ordinal);
            }
            EnumOp::Direct { receiver } => {
                let miss =
                    (!self.operation_plan().summary.guards.selected(pc)).then(|| self.miss_block());
                let object = self.load_root(receiver)?;
                // The exact layout has a sole nonempty variant. An empty
                // immediate here is a genuine wrong-variant fault.
                if let Some(miss) = miss {
                    let direct = self.is_direct(object);
                    self.require(direct, miss);
                }
                self.store_root(dst, object)?;
                (miss, [None; 2], None)
            }
            EnumOp::Scalar { receiver, tag } | EnumOp::Nested { receiver, tag, .. } => {
                let miss =
                    (!self.operation_plan().summary.guards.selected(pc)).then(|| self.miss_block());
                let bits = self.selected_payload(receiver, tag, miss)?;
                if let EnumOp::Nested { child, .. } = op {
                    let code = self.child_code(child, bits);
                    // The emitted code must dominate every use of the fact.
                    // A local miss can rejoin via Runtime. In a region it
                    // leaves the entire expansion and cannot reach this SSA.
                    let remember = (miss.is_none() || self.region.is_some()).then_some(dst);
                    let word = self.unpack_code(remember, child, code);
                    self.store_root(dst, word)?;
                    (miss, [None; 2], None)
                } else {
                    self.write_bits(dst, bits)?;
                    (miss, [None; 2], Some(dst))
                }
            }
        };
        if let Some(miss) = miss {
            self.recover(miss, |this| this.effect(pc, inputs, output))?;
        }
        Ok(())
    }

    fn construct_variant(
        &mut self,
        dst: u32,
        tag: u16,
        payload: EnumPayload,
    ) -> Result<ir::Value, BackendCompileError> {
        let bits = match payload {
            EnumPayload::Root(args) => return self.root_input(args, 0),
            EnumPayload::Empty => None,
            EnumPayload::Scalar(scalars) => {
                Some(self.argument_bits(self.scalar_input(scalars, 0)?)?)
            }
            EnumPayload::Nested { args, child } => {
                let code = self.packed_input(child, args, 0)?;
                Some(self.child_rank(child, code))
            }
        };
        self.flow
            .enums
            .insert(dst, EnumValue::Constructed { tag, bits });
        let prefix = empty_variant(tag);
        let Some(bits) = bits else {
            return Ok(self.builder.ins().iconst(self.pointer, prefix));
        };
        // Both canonical scalars and dense child ranks fit the high 33 bits.
        let high = self
            .builder
            .ins()
            .ishl_imm_u(bits, i64::from(heap::PAYLOAD_SHIFT));
        Ok(self
            .builder
            .ins()
            .bor_imm_u(high, prefix | heap::HAS_PAYLOAD as i64))
    }

    fn selected_payload(
        &mut self,
        receiver: u32,
        tag: u16,
        miss: Option<ir::Block>,
    ) -> Result<ir::Value, BackendCompileError> {
        if miss.is_none() {
            if let Some(payload) = self.flow.payload(receiver) {
                return Ok(self.builder.use_var(payload));
            }
            match self.flow.enums.get(&receiver).copied() {
                Some(EnumValue::Constructed {
                    bits: Some(bits), ..
                }) => return Ok(bits),
                Some(EnumValue::Loaded { code, .. }) => {
                    return Ok(self.builder.ins().iadd_imm_s(code, -1 - i64::from(tag)));
                }
                _ => {}
            }
        }
        let word = self.load_root(receiver)?;
        if let Some(miss) = miss {
            let valid = self.has_tag(word, TagStorage::Immediate, tag);
            self.require(valid, miss);
        }
        Ok(self.inline_payload(word))
    }

    fn inline_payload(&mut self, word: ir::Value) -> ir::Value {
        self.builder
            .ins()
            .sshr_imm_u(word, i64::from(heap::PAYLOAD_SHIFT))
    }

    // Code zero denotes vacancy. Only a direct Char interval also contains
    // a gap. Enclosing ranks are already dense, even at greater depths.
    fn child_rank(&mut self, layout: PackedEnum, code: ir::Value) -> ir::Value {
        let ordinal = self.builder.ins().iadd_imm_s(code, -1);
        let Some(start) = layout.rank_gap() else {
            return ordinal;
        };
        let after = self.builder.ins().icmp_imm_u(
            IntCC::UnsignedGreaterThanOrEqual,
            ordinal,
            i64::from(start + SURROGATE_COUNT),
        );
        let shifted = self
            .builder
            .ins()
            .iadd_imm_s(ordinal, -i64::from(SURROGATE_COUNT));
        self.builder.ins().select(after, shifted, ordinal)
    }

    fn child_code(&mut self, layout: PackedEnum, rank: ir::Value) -> ir::Value {
        let ordinal = if let Some(start) = layout.rank_gap() {
            let after = self.builder.ins().icmp_imm_u(
                IntCC::UnsignedGreaterThanOrEqual,
                rank,
                i64::from(start),
            );
            let shifted = self
                .builder
                .ins()
                .iadd_imm_s(rank, i64::from(SURROGATE_COUNT));
            self.builder.ins().select(after, shifted, rank)
        } else {
            rank
        };
        self.builder.ins().iadd_imm_s(ordinal, 1)
    }

    pub(super) fn packed_input(
        &mut self,
        layout: PackedEnum,
        args: CallArgs,
        index: u16,
    ) -> Result<ir::Value, BackendCompileError> {
        // A real snapshot can outlive the original local's value.
        if let Some(&src) = args
            .deferred_roots(&self.flow.body.ssa.operands)
            .get(usize::from(index))
        {
            return self.pack_enum(layout, src);
        }
        let word = self.root_input(args, index)?;
        Ok(self.pack_word(layout, word))
    }

    // Even an unused load of the root variable requests a second
    // block parameter and forces its incoming words to be assembled.
    pub(in crate::jit::compact::lower) fn pack_enum(
        &mut self,
        layout: PackedEnum,
        src: u32,
    ) -> Result<ir::Value, BackendCompileError> {
        Ok(match self.flow.enums.get(&src).copied() {
            Some(EnumValue::Loaded {
                layout: prior,
                code,
            }) if prior == layout => code,
            Some(EnumValue::Joined {
                layout: prior,
                code,
            }) if prior == layout => self.builder.use_var(code),
            Some(EnumValue::Constructed { tag, bits }) => {
                let base = layout
                    .encode(tag, bits.map(|_| 0))
                    .ok_or_else(|| internal_error("invalid packed constructor"))?;
                match bits {
                    Some(bits) => self.builder.ins().iadd_imm_s(bits, base as i64),
                    None => self.builder.ins().iconst(types::I64, base as i64),
                }
            }
            _ => {
                let word = self.load_root(src)?;
                self.pack_word(layout, word)
            }
        })
    }

    // Only admitted 64-bit immediates reach packed storage. Empty variants
    // have zero high bits, and Bool, Char and nested ranks are unsigned.
    fn pack_word(&mut self, layout: PackedEnum, word: ir::Value) -> ir::Value {
        let tag = self.enum_tag(word, TagStorage::Immediate);
        let Some((index, domain)) = layout.payload() else {
            return self.builder.ins().iadd_imm_s(tag, 1);
        };
        let mut extra = self
            .builder
            .ins()
            .ushr_imm_u(word, i64::from(heap::PAYLOAD_SHIFT));
        let binary = index == 0 && layout.variants() == 2;
        let base = if binary {
            // Here the tag itself is the predicate for the later variant.
            // Its payload is zero, so the two contributions are disjoint.
            self.builder
                .ins()
                .imul_imm_u(tag, i64::from(domain.max_bits()) + 1)
        } else {
            tag
        };
        let code = self.builder.ins().iadd_imm_s(base, 1);
        if !binary && u32::from(index) + 1 < layout.variants() {
            let after =
                self.builder
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedGreaterThan, tag, i64::from(index));
            let span = self
                .builder
                .ins()
                .iconst(types::I64, i64::from(domain.max_bits()));
            extra = self.builder.ins().select(after, span, extra);
        }
        self.builder.ins().iadd(code, extra)
    }

    // Consume an initialized code (a fixed array or a guarded Buffer).
    // The scalar interval includes the zero payload itself.
    pub(super) fn unpack_enum(
        &mut self,
        dst: u32,
        layout: PackedEnum,
        raw: ir::Value,
    ) -> ir::Value {
        let code = self.builder.ins().uextend(types::I64, raw);
        self.unpack_code(Some(dst), layout, code)
    }

    fn unpack_code(&mut self, dst: Option<u32>, layout: PackedEnum, code: ir::Value) -> ir::Value {
        if let Some(dst) = dst {
            self.flow
                .enums
                .insert(dst, EnumValue::Loaded { layout, code });
        }
        let ordinal = self.builder.ins().iadd_imm_s(code, -1);
        let Some((index, domain)) = layout.payload() else {
            return self.inline_empty(ordinal);
        };
        let span = i64::from(domain.max_bits());
        let bits = self.builder.ins().iadd_imm_s(ordinal, -i64::from(index));
        let present = self.in_payload(code, layout.variants(), index, span);
        let high = self
            .builder
            .ins()
            .ishl_imm_u(bits, i64::from(heap::PAYLOAD_SHIFT));
        let payload = self
            .builder
            .ins()
            .bor_imm_u(high, empty_variant(index) | heap::HAS_PAYLOAD as i64);
        let tag = if u32::from(index) + 1 == layout.variants() {
            ordinal
        } else {
            let shifted = self.builder.ins().iadd_imm_s(ordinal, -span);
            if index == 0 {
                shifted
            } else {
                let before = self.builder.ins().icmp_imm_u(
                    IntCC::UnsignedLessThan,
                    ordinal,
                    i64::from(index),
                );
                self.builder.ins().select(before, ordinal, shifted)
            }
        };
        let empty = self.inline_empty(tag);
        self.builder.ins().select(present, payload, empty)
    }

    // Loaded codes come from initialized arrays, checked Buffer reads
    // or a valid child rank. Only interior domains need both bounds.
    fn in_payload(&mut self, code: ir::Value, variants: u32, tag: u16, span: i64) -> ir::Value {
        let first = 1 + i64::from(tag);
        let (cc, value, limit) = if variants == 1 {
            return self.builder.ins().iconst(types::I8, 1);
        } else if variants == 2 {
            let empty = if tag == 0 { 2 + span } else { 1 };
            (IntCC::NotEqual, code, empty)
        } else if tag == 0 {
            (IntCC::UnsignedLessThanOrEqual, code, first + span)
        } else if u32::from(tag) + 1 == variants {
            (IntCC::UnsignedGreaterThanOrEqual, code, first)
        } else {
            let offset = self.builder.ins().iadd_imm_s(code, -first);
            (IntCC::UnsignedLessThanOrEqual, offset, span)
        };
        self.builder.ins().icmp_imm_u(cc, value, limit)
    }

    fn inline_empty(&mut self, tag: ir::Value) -> ir::Value {
        let field = self
            .builder
            .ins()
            .ishl_imm_u(tag, i64::from(heap::TAG_SHIFT));
        self.builder.ins().bor_imm_u(field, heap::INLINE as i64)
    }

    fn is_direct(&mut self, word: ir::Value) -> ir::Value {
        let flag = self.builder.ins().band_imm_u(word, heap::INLINE as i64);
        self.builder.ins().icmp_imm_u(IntCC::Equal, flag, 0)
    }

    fn has_tag(&mut self, word: ir::Value, storage: TagStorage, tag: u16) -> ir::Value {
        let (actual, expected) = match storage {
            TagStorage::Direct(ordinal) if tag == ordinal => return self.is_direct(word),
            TagStorage::Direct(_) => (word, empty_variant(tag)),
            TagStorage::Immediate => {
                let mask = i64::from(u16::MAX) << heap::TAG_SHIFT;
                let field = self.builder.ins().band_imm_u(word, mask);
                (field, i64::from(tag) << heap::TAG_SHIFT)
            }
            TagStorage::Header => (self.enum_tag(word, storage), i64::from(tag)),
        };
        self.builder
            .ins()
            .icmp_imm_u(IntCC::Equal, actual, expected)
    }

    /// The verifier and typed ingress guarantee a live, canonical value.
    /// A variant test observes this word again on every execution.
    fn enum_tag(&mut self, word: ir::Value, storage: TagStorage) -> ir::Value {
        let shifted = self
            .builder
            .ins()
            .ushr_imm_u(word, i64::from(heap::TAG_SHIFT));
        // try_join can forward an immediate Err into a normally boxed
        // Result. Only the ordinal bits are common to both immediate forms.
        let inline_tag = self.builder.ins().band_imm_u(shifted, i64::from(u16::MAX));
        match storage {
            TagStorage::Immediate => inline_tag,
            TagStorage::Header => self.enum_word(word, inline_tag, |this| {
                let ordinal = this.builder.ins().load(
                    types::I16,
                    MemFlagsData::trusted(),
                    word,
                    heap::TAG as i32,
                );
                this.builder.ins().uextend(types::I64, ordinal)
            }),
            TagStorage::Direct(ordinal) => {
                let object = self.is_direct(word);
                let tag = self.builder.ins().iconst(types::I64, i64::from(ordinal));
                self.builder.ins().select(object, tag, inline_tag)
            }
        }
    }

    // An active nonempty variant with references or multiple fields
    // always has a tail. A single scalar can also arrive as a forwarded
    // immediate Err. Never dereference that word, even on a selected edge.
    pub(super) fn selected_scalar(&mut self, word: ir::Value, offset: i32) -> ir::Value {
        let bits = self.inline_payload(word);
        self.enum_word(word, bits, |this| {
            this.payload_load(types::I64, word, offset)
        })
    }

    fn enum_word(
        &mut self,
        word: ir::Value,
        immediate: ir::Value,
        load: impl FnOnce(&mut Self) -> ir::Value,
    ) -> ir::Value {
        let inline = self.builder.ins().band_imm_u(word, heap::INLINE as i64);
        let boxed = self.builder.create_block();
        let join = self.builder.create_block();
        self.builder.append_block_param(join, types::I64);
        self.builder
            .ins()
            .brif(inline, join, &[immediate.into()], boxed, &[]);
        self.builder.switch_to_block(boxed);
        let value = load(self);
        self.builder.ins().jump(join, &[value.into()]);
        self.builder.switch_to_block(join);
        self.builder.block_params(join)[0]
    }
}

fn empty_variant(tag: u16) -> i64 {
    (heap::INLINE | (usize::from(tag) << heap::TAG_SHIFT)) as i64
}
