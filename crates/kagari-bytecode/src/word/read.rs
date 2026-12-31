//! Framing and field extraction shared by the wire decoder and execution.

use std::{mem::offset_of, ops::Range};

use super::{
    CompactOp, DecodeError, MAX_INDEX24, MAX_INTERFACE_CONTRACT, Opcode, ResultSlot, form::Form,
};

pub(super) const FUNCTION_FLAGS_SHIFT: u32 = 24;
pub(super) const RESULT_KIND_SHIFT: u32 = 16;
pub(super) const INTERFACE_CONTRACT_SHIFT: u32 = 18;

pub(super) const REF_RESULT_FLAG: u8 = 2;

/// The primary word's lanes, with register high bytes from an optional `Wide`.
/// Accessors do not validate which lanes are registers for a given opcode.
#[derive(Clone, Copy)]
pub struct Lanes {
    pub(super) low: [u8; 4],
    pub(super) high: [u8; 4],
}

impl Lanes {
    /// Replace the B:C data field of an ABx primary word, leaving A and the tag intact.
    pub fn replace_bx(primary: CompactOp, bx: u16) -> CompactOp {
        let [tag, a, _, _] = primary.to_le_bytes();
        let [b, c] = bx.to_le_bytes();
        CompactOp::from_le_bytes([tag, a, b, c])
    }

    #[inline]
    pub fn a(self) -> u32 {
        u32::from(u16::from_le_bytes([self.low[1], self.high[1]]))
    }

    #[inline]
    pub fn b(self) -> u32 {
        u32::from(u16::from_le_bytes([self.low[2], self.high[2]]))
    }

    #[inline]
    pub fn c(self) -> u32 {
        u32::from(u16::from_le_bytes([self.low[3], self.high[3]]))
    }

    #[inline]
    pub fn bx(self) -> u16 {
        u16::from_le_bytes([self.low[2], self.low[3]])
    }

    #[inline]
    pub fn signed_bx(self) -> i16 {
        self.bx() as i16
    }

    #[inline]
    pub fn signed_b(self) -> i32 {
        i32::from(self.low[2] as i8)
    }

    #[inline]
    pub fn signed_c(self) -> i32 {
        i32::from(self.low[3] as i8)
    }

    /// The low C lane as a flag byte, with no register widening.
    #[inline]
    pub fn flags_c(self) -> u8 {
        self.low[3]
    }

    #[inline]
    pub fn await_result(self) -> Option<ResultSlot> {
        result_slot(self.flags_c(), self.b())
    }
}

/// Raw payload of an extension word. Its interpretation depends on the opcode.
#[derive(Clone, Copy)]
pub struct Extension(pub CompactOp);

impl Extension {
    #[inline]
    pub fn bits(self) -> u32 {
        self.0.0
    }

    #[inline]
    pub fn signed_offset(self) -> i64 {
        i64::from(self.bits() as i32)
    }

    #[inline]
    pub fn function_target(self) -> u32 {
        self.bits() & MAX_INDEX24
    }

    /// Replace only the 24-bit target; return `None` if it does not fit.
    pub fn replace_function_target(self, target: u32) -> Option<CompactOp> {
        (target <= MAX_INDEX24).then(|| CompactOp((self.bits() & !MAX_INDEX24) | target))
    }

    #[inline]
    pub(super) fn function_flags(self) -> u8 {
        (self.bits() >> FUNCTION_FLAGS_SHIFT) as u8
    }

    #[inline]
    pub fn direct_result(self, lanes: Lanes) -> Option<ResultSlot> {
        result_slot(self.function_flags(), lanes.c())
    }

    #[inline]
    pub(super) fn result_register(self) -> u32 {
        self.bits() & u32::from(u16::MAX)
    }

    #[inline]
    pub(super) fn closure_flags(self) -> u8 {
        (self.bits() >> RESULT_KIND_SHIFT) as u8
    }

    #[inline]
    pub fn closure_result(self) -> Option<ResultSlot> {
        result_slot(self.closure_flags(), self.result_register())
    }

    #[inline]
    pub(super) fn interface_flags(self) -> u8 {
        ((self.bits() >> RESULT_KIND_SHIFT) & 3) as u8
    }

    #[inline]
    pub fn interface_result(self) -> Option<ResultSlot> {
        result_slot(self.interface_flags(), self.result_register())
    }

    #[inline]
    pub fn interface_contract(self) -> u32 {
        self.bits() >> INTERFACE_CONTRACT_SHIFT
    }

    /// Replace only the 14-bit contract; return `None` if it does not fit.
    pub fn replace_interface_contract(self, contract: u32) -> Option<CompactOp> {
        (contract <= MAX_INTERFACE_CONTRACT).then(|| {
            let result_mask = (1 << INTERFACE_CONTRACT_SHIFT) - 1;
            CompactOp((self.bits() & result_mask) | (contract << INTERFACE_CONTRACT_SHIFT))
        })
    }
}

#[inline]
pub(super) fn result_slot(kind: u8, reg: u32) -> Option<ResultSlot> {
    match kind {
        0 if reg == 0 => Some(ResultSlot::Unit),
        1 => Some(ResultSlot::Scalar(reg)),
        REF_RESULT_FLAG => Some(ResultSlot::Ref(reg)),
        _ => None,
    }
}

/// The words of one instruction, read at a supplied logical word PC.
///
/// This is a framing/field view, not admission or proof of an instruction start.
/// It accepts opaque extensions (including runtime relocations) and does not
/// validate lane use, canonical encodings, operands or control flow. Use
/// [`super::decode_at`] for structural decoding of an untrusted encoding.
#[derive(Clone, Copy)]
pub struct InstructionWords {
    pub opcode: Opcode,
    pub lanes: Lanes,
    pub next_pc: usize,
    pub(super) wide: bool,
    extended: bool,
    extension: Extension,
}

impl InstructionWords {
    /// Read the tag, optional `Wide` and opcode-implied extension. Errors only
    /// on missing words, reserved opcode tags, or a chained `Wide`.
    #[inline]
    pub fn at(words: &[CompactOp], pc: usize) -> Result<Self, DecodeError> {
        let first = words
            .get(pc)
            .ok_or(DecodeError::MissingInstruction { pc })?;
        let low = first.to_le_bytes();
        let (low, high, primary_pc) = if low[0] == Opcode::Wide as u8 {
            let primary_pc = pc + 1;
            let primary = words.get(primary_pc).ok_or(DecodeError::TrailingWide)?;
            (primary.to_le_bytes(), low, primary_pc)
        } else {
            (low, [0; 4], pc)
        };
        let (opcode, extended) = Opcode::read_tag(low[0])?;
        if opcode == Opcode::Wide {
            return Err(DecodeError::ChainedWide);
        }
        let mut next_pc = primary_pc + 1;
        let extension = if extended {
            let extension = *words
                .get(next_pc)
                .ok_or(DecodeError::MissingExtension { opcode })?;
            next_pc += 1;
            extension
        } else {
            CompactOp(0)
        };
        Ok(Self {
            opcode,
            lanes: Lanes { low, high },
            next_pc,
            wide: primary_pc != pc,
            extended,
            extension: Extension(extension),
        })
    }

    /// Read an ABx or extension-word index from its opcode-implied location.
    #[inline]
    pub fn index(self) -> u32 {
        if self.extended {
            self.extension.bits()
        } else {
            u32::from(self.lanes.bx())
        }
    }

    /// Read an AsBx or extension-word branch offset, with sign extension.
    #[inline]
    pub fn relative_offset(self) -> i64 {
        if self.extended {
            self.extension.signed_offset()
        } else {
            i64::from(self.lanes.signed_bx())
        }
    }

    /// Word PC of a `ForLoop`'s offset extension, the taken-poll origin key.
    pub fn for_loop_back_edge_origin_pc(self) -> Option<usize> {
        for_loop_back_edge_origin_pc(self.opcode, self.next_pc)
    }

    /// The extension payload, or zero for an opcode with no extension.
    #[inline]
    pub fn extension(self) -> Extension {
        self.extension
    }
}

/// One instruction with its framing resolved for repeated execution.
///
/// A linked body resolves each verified instruction once. `a`, `b` and `c`
/// are the register lanes after `Wide`. Original framing survives changes to
/// the dispatch key. The payload holds a table index, a sign-extended
/// immediate, an absolute target word PC for a relative branch, or the extension
/// bits (zero if absent). Linked script targets use all 32 payload bits.
/// Their dispatch already identifies the original opcode, leaving the low
/// framing bits for the result kind, tail certificate or closure binding.
///
/// ```
/// use kagari_bytecode::word::{Opcode, Operands, encode, read::InstructionWords};
///
/// let encoded = encode(Opcode::AddI32Imm, Operands::AluImm { dst: 1, lhs: 2, imm: -3 })?;
/// let prepared = InstructionWords::at(encoded.as_words(), 0)?.resolve();
/// assert_eq!(prepared.opcode(), Opcode::AddI32Imm);
/// assert_eq!((prepared.a(), prepared.b(), prepared.signed_c()), (1, 2, -3));
/// assert_eq!(prepared.next_pc(0), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct PreparedInstruction {
    payload: u32,
    a: u16,
    b: u16,
    c: u16,
    framing: u8,
    /// The selected action. Debuggers use [`Self::original_opcode`].
    pub dispatch: Dispatch,
}

// The AArch64 interpreter consumes this in-memory layout directly.
// Neither the record nor its dispatch key is serialized.
const _: () = {
    assert!(size_of::<PreparedInstruction>() == 12);
    assert!(offset_of!(PreparedInstruction, payload) == 0);
    assert!(offset_of!(PreparedInstruction, a) == 4);
    assert!(offset_of!(PreparedInstruction, b) == 6);
    assert!(offset_of!(PreparedInstruction, c) == 8);
    assert!(offset_of!(PreparedInstruction, dispatch) == 11);
};

/// Primary selection in a linked record. Specialized register binaries
/// keep the original three lanes and map back to [`Opcode::NumericBinary`].
/// These discriminants are private to execution and have no wire encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatch {
    Word(Opcode),
    AddF64,
    MulF64,
    SubF64,
    DivF64,
    /// Immediate variant with its tag in the unused reference lane.
    EnumTagOnly,
    /// Immediate variant with one scalar and its tag in the unused reference lane.
    EnumScalar,
    /// The payload is the complete outgoing reference window.
    EnumRef,
    /// Unboxed construction requiring the full outgoing root window.
    EnumPortable,
    /// Ordinary storage is proven safe, independently of issued Host handles.
    SafeEnumRef,
    SafeEnumPortable,
    SafeSetStructFieldRef,
    SafeArraySetRef,
    /// Two scalar copies, B to A and the payload slot to C.
    RangeBounds,
    /// Initialize cursor A from B and C. The payload selects an inclusive limit.
    RangeOpenSigned,
    RangeOpenUnsigned,
    /// Apply the pending step to cursor B and yield its current item into A.
    RangeYield,
    /// The linked site converts between a managed root and a physical pair.
    WideField,
    /// VM-only transfers selected from the verified frame plan.
    ComponentMove,
    ComponentStage,
    ComponentEffect,
    ComponentSafeStorage,
    ComponentWideField,
    ComponentNative,
    /// MakeClosure uses its framing byte for the exact-target bit.
    ComponentClosure,
}

impl Dispatch {
    /// Only discharges ordinary storage checks, never retention or GC barriers.
    pub fn storage_safe(self) -> bool {
        matches!(
            self,
            Self::SafeEnumRef
                | Self::SafeEnumPortable
                | Self::SafeSetStructFieldRef
                | Self::SafeArraySetRef
                | Self::ComponentSafeStorage
        )
    }
}

const _: () = assert!(size_of::<Dispatch>() == 1);
const WIDE: u8 = 1 << 7;
const RESULT_KIND: u8 = 3;
const PREPARED_SELF_TAIL: u8 = 1 << 2;
const EXACT_CLOSURE: u8 = 1;

impl InstructionWords {
    /// Resolve this framing into a [`PreparedInstruction`].
    #[inline]
    pub fn resolve(self) -> PreparedInstruction {
        let lanes = self.lanes;
        let len = 1 + u8::from(self.wide) + u8::from(self.extended);
        let payload = match self.opcode.form() {
            Form::Index16 | Form::Index24 => self.index(),
            Form::Imm16 => i32::from(lanes.signed_bx()) as u32,
            form if form.is_relative() => {
                // The base is the prefix PC, not the primary or next word.
                // Verification proves the sum is in this body. Wrapping keeps
                // framing well-defined for an isolated, unverified branch too.
                let start = self.next_pc.wrapping_sub(usize::from(len));
                (start as u32).wrapping_add_signed(self.relative_offset() as i32)
            }
            _ => self.extension.bits(),
        };
        let framing = match self.opcode {
            Opcode::CallDirect | Opcode::CallHelper => {
                self.extension.function_flags().min(RESULT_KIND)
            }
            Opcode::MakeClosure => 0,
            op => op as u8,
        };
        PreparedInstruction {
            dispatch: Dispatch::Word(self.opcode),
            framing: framing | if self.wide { WIDE } else { 0 },
            a: lanes.a() as u16,
            b: lanes.b() as u16,
            c: lanes.c() as u16,
            payload,
        }
    }
}

impl PreparedInstruction {
    /// The verified primary opcode at this word PC, before specialization.
    pub fn original_opcode(self) -> Opcode {
        if let Dispatch::Word(
            op @ (Opcode::CallDirect | Opcode::CallHelper | Opcode::MakeClosure),
        ) = self.dispatch
        {
            return op;
        }
        if self.dispatch == Dispatch::ComponentClosure {
            return Opcode::MakeClosure;
        }
        Opcode::read_tag(self.framing & !WIDE)
            .expect("verified opcode")
            .0
    }

    /// Principal executable action, which may differ from the checked origin.
    #[inline]
    pub fn opcode(self) -> Opcode {
        match self.dispatch {
            Dispatch::Word(op) => op,
            Dispatch::ComponentMove => Opcode::MoveRef,
            Dispatch::ComponentStage => Opcode::MoveToOutRef,
            Dispatch::ComponentNative => Opcode::CallNative,
            Dispatch::ComponentClosure => Opcode::MakeClosure,
            Dispatch::WideField
            | Dispatch::ComponentWideField
            | Dispatch::ComponentEffect
            | Dispatch::ComponentSafeStorage => self.original_opcode(),
            Dispatch::SafeSetStructFieldRef => Opcode::SetStructFieldRef,
            Dispatch::SafeArraySetRef => Opcode::ArraySetRef,
            Dispatch::RangeBounds => Opcode::MoveScalar,
            Dispatch::RangeYield => Opcode::NumericBinaryImm,
            Dispatch::EnumTagOnly
            | Dispatch::EnumScalar
            | Dispatch::EnumRef
            | Dispatch::SafeEnumRef
            | Dispatch::SafeEnumPortable
            | Dispatch::EnumPortable => Opcode::MakeEnum,
            Dispatch::AddF64
            | Dispatch::MulF64
            | Dispatch::SubF64
            | Dispatch::DivF64
            | Dispatch::RangeOpenSigned
            | Dispatch::RangeOpenUnsigned => Opcode::NumericBinary,
        }
    }

    /// Borrow the underlying operation outside VM component dispatch.
    pub fn without_components(mut self) -> Self {
        self.dispatch = match self.dispatch {
            Dispatch::ComponentWideField => Dispatch::WideField,
            Dispatch::ComponentSafeStorage => match self.original_opcode() {
                Opcode::SetStructFieldRef => Dispatch::SafeSetStructFieldRef,
                Opcode::ArraySetRef => Dispatch::SafeArraySetRef,
                Opcode::MakeEnum => Dispatch::SafeEnumPortable,
                _ => unreachable!("verified component storage"),
            },
            Dispatch::ComponentMove
            | Dispatch::ComponentStage
            | Dispatch::ComponentNative
            | Dispatch::ComponentClosure
            | Dispatch::ComponentEffect => Dispatch::Word(self.opcode()),
            other => other,
        };
        self
    }

    /// Replace the action at a verified instruction start without moving any
    /// word or ordinal. The caller must bind the lanes to the projected frame.
    pub fn replace_action(&mut self, dispatch: Dispatch, lanes: [u32; 3], payload: u32) {
        [self.a, self.b, self.c] = lanes.map(|i| u16::try_from(i).expect("verified frame lane"));
        // A counted-range projection can displace a direct call. A native
        // input shift keeps its dispatch and must retain the call flags.
        if dispatch != self.dispatch {
            self.framing = (self.framing & WIDE) | self.original_opcode() as u8;
        }
        self.dispatch = dispatch;
        self.payload = payload;
    }

    /// Insert private scalar locals before the original outgoing window.
    /// Empty bank operands need no relocation and can name no outgoing slot.
    pub fn relocate_scalar_window(&mut self, outgoing: Range<usize>, extra: usize) {
        let opcode = self.opcode();
        let lane = match (opcode, opcode.form()) {
            (Opcode::MoveToOutScalar, _) => &mut self.a,
            (_, Form::Call | Form::Construct) | (Opcode::MakeArrayScalar, _) => &mut self.b,
            (_, Form::CallClosure | Form::CallInterface) => &mut self.c,
            _ => return,
        };
        let base = usize::from(*lane);
        if outgoing.contains(&base) {
            *lane = u16::try_from(base + extra).expect("verified projected scalar window");
        }
    }

    /// A reference-free variant consumes no reference operands. Keep the
    /// original site key for effect dispatch and precise observation.
    pub fn specialize_inline_enum(&mut self, tag: u16, payload: bool) {
        assert_eq!(self.opcode(), Opcode::MakeEnum);
        self.a = tag;
        self.dispatch = if payload {
            Dispatch::EnumScalar
        } else {
            Dispatch::EnumTagOnly
        };
    }

    /// Replace the numeric extension with a body-local operation key.
    pub fn relocate_numeric(&mut self, key: CompactOp) {
        assert!(matches!(
            self.opcode(),
            Opcode::NumericUnary
                | Opcode::NumericConvert
                | Opcode::NumericBinary
                | Opcode::NumericBinaryImm
        ));
        self.payload = key.0;
    }

    /// Register lane A after `Wide`.
    #[inline]
    pub fn a(self) -> u32 {
        u32::from(self.a)
    }

    /// Register lane B after `Wide`.
    #[inline]
    pub fn b(self) -> u32 {
        u32::from(self.b)
    }

    /// Register lane C after `Wide`.
    #[inline]
    pub fn c(self) -> u32 {
        u32::from(self.c)
    }

    /// Lane B's low byte as a signed `i8`.
    #[inline]
    pub fn signed_b(self) -> i32 {
        i32::from(self.b as u8 as i8)
    }

    /// Lane C's low byte as a signed `i8`.
    #[inline]
    pub fn signed_c(self) -> i32 {
        i32::from(self.c as u8 as i8)
    }

    /// Lane C's low byte as a flag byte, with no register widening.
    #[inline]
    pub fn flags_c(self) -> u8 {
        self.c as u8
    }

    /// Select the shared dispatch table and preserve the use's word PC
    /// in the two spare lanes of this ABx instruction.
    pub fn relocate_switch(&mut self, table: u32, pc: u32) {
        assert_eq!(self.opcode(), Opcode::Switch);
        self.payload = table;
        self.b = pc as u16;
        self.c = (pc >> 16) as u16;
    }

    /// Base word of a linked Switch, relative to the leased body.
    #[inline]
    pub fn switch_base(self) -> usize {
        usize::from(self.b) | (usize::from(self.c) << 16)
    }

    /// Bind an `Await` to its verified suspension site in the owning body.
    /// The original operand, result lanes and instruction length stay intact.
    pub fn relocate_await(&mut self, site: u32) {
        assert_eq!(self.opcode(), Opcode::Await);
        self.payload = site;
    }

    /// The `ABx` or `Index24` table index. A linked switch or await indexes
    /// its body's shared dispatch tables or suspension sites respectively.
    #[inline]
    pub fn index(self) -> u32 {
        self.payload
    }

    /// The `Imm16` or `AluImm32` immediate.
    #[inline]
    pub fn imm(self) -> i32 {
        self.payload as i32
    }

    /// Relocate a resolved word target to its ordinal in a linked execution image.
    /// The caller supplies the verified instruction-start mapping for this body.
    pub fn relocate_branch(&mut self, ordinal: u32) {
        assert!(self.opcode().form().is_relative());
        self.payload = ordinal;
    }

    /// Absolute target in word PCs before relocation, execution ordinals afterwards.
    #[inline]
    pub fn branch_target(self) -> usize {
        self.payload as usize
    }

    /// The prepared payload. Linked script targets no longer use the wire
    /// extension layout. Read them with [`Self::script_target`].
    #[inline]
    pub fn extension(self) -> Extension {
        Extension(CompactOp(self.payload))
    }

    /// Bind a direct slot, exact helper or exact resume after resolving
    /// the instruction's local function operand.
    pub fn relocate_script_target(&mut self, target: u32) {
        debug_assert!(matches!(
            self.opcode(),
            Opcode::CallDirect | Opcode::CallHelper | Opcode::MakeFuture
        ));
        self.payload = target;
    }

    /// Bind a named slot or exact captured body without tagging its address.
    pub fn relocate_closure(&mut self, target: u32, exact: bool) {
        debug_assert_eq!(self.opcode(), Opcode::MakeClosure);
        self.framing = (self.framing & WIDE) | if exact { EXACT_CLOSURE } else { 0 };
        self.payload = target;
    }

    /// Full address of a linked direct call, helper, closure or future.
    #[inline]
    pub fn script_target(self) -> u32 {
        self.payload
    }

    /// Whether this linked closure captures an exact body from its lease.
    #[inline]
    pub fn is_exact_closure(self) -> bool {
        debug_assert_eq!(self.opcode(), Opcode::MakeClosure);
        self.framing & EXACT_CLOSURE != 0
    }

    /// The result slot of a `Call`-form instruction.
    #[inline]
    pub fn direct_result(self) -> Option<ResultSlot> {
        let kind = match self.dispatch {
            Dispatch::Word(Opcode::CallDirect | Opcode::CallHelper) => self.framing & RESULT_KIND,
            _ => self.extension().function_flags(),
        };
        result_slot(kind, self.c())
    }

    /// Attach the verifier's self-tail certificate at link time.
    pub fn certify_self_tail(&mut self) {
        debug_assert_eq!(self.opcode(), Opcode::CallDirect);
        self.framing |= PREPARED_SELF_TAIL;
    }

    /// Whether the linker attached a self-tail certificate to this direct call.
    #[inline]
    pub fn is_self_tail(self) -> bool {
        debug_assert_eq!(self.opcode(), Opcode::CallDirect);
        self.framing & PREPARED_SELF_TAIL != 0
    }

    /// The result slot of an `Await`.
    #[inline]
    pub fn await_result(self) -> Option<ResultSlot> {
        result_slot(self.flags_c(), self.b())
    }

    /// The word PC of the next instruction start.
    #[inline]
    pub fn next_pc(self, pc: usize) -> usize {
        let extended = self.original_opcode().form().has_extension();
        pc + 1 + usize::from(self.framing >> 7) + usize::from(extended)
    }
}

pub(super) fn for_loop_back_edge_origin_pc(opcode: Opcode, next_pc: usize) -> Option<usize> {
    opcode.loop_control()?;
    next_pc.checked_sub(1)
}
