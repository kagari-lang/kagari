//! MC03 architectural word grammar. Each [`CompactOp`] is a little-endian
//! `u32`, with lanes `[C:8][B:8][A:8][opcode:8]` from most to least significant.
//! An extension word is payload, not an opcode. `Wide` supplies `[C_hi][B_hi]
//! [A_hi][opcode]` before the primary word, only for register lanes. It must
//! supply at least one nonzero high byte; unused low and high lanes must be zero.
//!
//! | Opcodes | Primary lanes (A, B, C) | Extension word |
//! | --- | --- | --- |
//! | `LoadImmI` | scalar dst, signed `i16` in B:C (`AsBx`) | — |
//! | `LoadConst`, `Switch` | scalar dst/selector, `u16` index in B:C (`ABx`) | — |
//! | `LoadConstWide` | scalar dst, 0, 0 | `[0:8][constant index:24]` |
//! | `MoveRef/Scalar`, `MoveToOutRef/Scalar` | dst, src, 0; same bank, outgoing dst is absolute | — |
//! | `Add/Sub/MulI32`, `Add/SubI64`, `Eq/LtI32`, `LtI64` | scalar dst, lhs, rhs (`ABC`) | — |
//! | `Add/Sub/MulI32Imm`, `Add/SubI64Imm` | scalar dst, lhs, signed `i8` | — |
//! | `NumericBinaryImm` | scalar dst, lhs, signed `i8` | binary operation and exact input types |
//! | `RemI32Imm` | scalar dst, lhs, 0 | signed `i32` divisor |
//! | `Jump`, `JumpBack`, `JumpIfTrue/False` | 0 or scalar condition, signed `i16` in B:C (`AsBx`) | — |
//! | `JumpLong`, `JumpBackLong`, `JumpIfTrueLong/FalseLong` | 0 or scalar condition, 0, 0 | signed `i32` offset |
//! | `CallDirect` | ref base, scalar base, return register or 0 | `[return kind:8][target index:24]` |
//! | `CallNative` | ref base, scalar base, return register or 0 | `[return kind:8][zero:8][local import:16]` |
//! | `MakeFuture` | ref capture base, scalar capture base, ref dst | `[2:8][resume FunctionRef:24]` |
//! | `ReturnRef/Scalar` | return register, 0, 0 | — |
//! | `ReturnUnit`, `Trap` | 0, 0, 0 | — |
//! | `JumpIfEqI32`, `JumpIfLtI32`, `JumpIfLtI32Imm` | scalar lhs, scalar rhs or signed `i8`, flags | signed `i32` offset |
//! | `ForLoopI32/I64`, `ForLoopNeI32/I64` | scalar index, scalar limit, signed `i8` step | signed `i32` offset |
//! | `Await` | future ref, result register or 0, result kind | — |
//! | `HostGetFieldScalar/Ref`, `HostSetFieldScalar/Ref` | receiver ref, value dst (get) or src (set) in the opcode's bank, 0 | `[0:16][field table index:16]` |
//! | `MakeStruct`, `MakeEnum` | ref base, scalar base, ref dst | `[0 or variant:16][layout:16]` |
//! | `GetStructFieldScalar/Ref` | receiver ref, dst in the opcode's bank, 0 | `[field:16][layout:16]` |
//! | `SetStructFieldScalar/Ref` | receiver ref, src in the opcode's bank, 0 | `[field:16][layout:16]` |
//! | `GetEnumPayloadScalar/Ref` | receiver ref, dst in the opcode's bank, payload position (`u8`) | `[variant:16][layout:16]` |
//! | `EnumTag`, `TestEnumVariant` | receiver ref, scalar dst, 0 | `[0 or variant:16][layout:16]` |
//! | `LoadStaticScalar/Ref`, `StoreStaticScalar/Ref` | value dst (load) or src (store) in the opcode's bank, `u16` static index in B:C (`ABx`) | — |
//! | `MakeClosure` | ref capture base, scalar capture base, ref dst | `[0:8][target FunctionRef:24]` |
//! | `CallClosure` | receiver ref, ref argument base, scalar argument base | `[0:8][result kind:8][result register:16]` |
//! | `CaptureRef/Scalar` | capture destination in its bank, 0, 0 | — |
//! | `MakeCellScalar/Ref`, `ReadCellScalar/Ref`, `WriteCellScalar/Ref` | cell ref, payload register in the opcode's bank, 0 | — |
//! | `MakeArrayScalar/Ref` | ref dst, element window base in the opcode's bank, 0 | `[0:16][element count:16]` |
//! | `StringPartsJoin` | ref dst, parts ref, separator ref | — |
//! | `DisplayString` | ref dst, String source ref, 0 | — |
//! | `FormatBuiltin` | ref dst, builtin source slot, exact type and Debug flag | — |
//! | `HashValue` | scalar `i64` dst, exact builtin or member-tuple source, hash mode | — |
//! | `CallHelper` | ref argument base, scalar argument base, result register | `[result kind:8][exact local helper FunctionRef:24]` |
//! | `IdentityEq/IdentityNotEq` | scalar bool dst, left ref, right ref | — |
//! | `StringEq/StringNotEq` | scalar bool dst, left String ref, right String ref | — |
//! | `StrConcatN` | ref dst, outgoing ref base, ref array temporary | `[0:16][fragment count:16]` |
//! | `LoadString` | ref dst, `u16` constant index in B:C (`ABx`) | — |
//! | `LoadStringWide` | ref dst, 0, 0 | `[0:8][constant index:24]` |
//! | `ArrayGetScalar/Ref`, `ArraySetScalar/Ref` | array ref, index scalar, element dst (get) or src (set) in the opcode's bank | — |
//! | `ArrayRepeatScalar/Ref` | dst ref, local element src in the opcode's bank, local `u64` count scalar | — |
//! | `MakeErrResidual`, `ForwardErrOrigin` | ref dst, original ref, replacement ref | `[0:16][owning-module native import:16]` |
//! | `MakeResultErr` | ref base, scalar base, ref dst | `[variant:16][layout:16]` |
//! | `MakeInterface` | ref dst, concrete receiver, receiver bank (0 ref, 1 scalar) | `[0:16][owning-module vtable:16]` |
//! | `UpcastInterface` | ref dst, boxed ref src, 0 (exact views from slot types) | — |
//! | `CallInterface` | interface receiver ref, ref argument base, scalar argument base | `[body call contract:14][result kind:2][result register:16]` |
//!
//! In `ABx` and `AsBx`, B contains the low byte and C the high byte. The
//! return/result kind is `0` Unit, `1` Scalar, `2` Ref; Unit leaves its register
//! lane unused. Only a signature can determine which `CallDirect` argument or
//! `MakeFuture` capture bases are unused. Compare-branch flags are `0` for branch
//! on true (`lhs < rhs` or `lhs == rhs`), `1` for branch on false, and all other values are reserved.
//! `Jump` and `JumpLong` are strictly forward and do not poll. `JumpBack` and
//! `JumpBackLong` take non-positive offsets (including a self-loop) and always
//! poll before the transfer. Conditional branches and `Switch` target only
//! forward instruction starts. `Switch` matches discrete scalar values only.
//! All counted loops check `index + sign_extend(step)` in their
//! signed width and trap without writing on overflow. On success they commit
//! `index` before comparing the new value with the
//! distinct `limit` slot. `ForLoop` tests signed less-than and `ForLoopNe`
//! tests inequality, even if the step skipped the limit. If true, poll before
//! taking the strictly backward transfer; otherwise fall through. The required
//! origin at the logical start identifies the checked update. The required
//! origin at the offset extension identifies the original back-edge poll;
//! that word is never a branch target.
//! Tag `0x1c` is reserved and invalid, including after a `Wide` prefix.
//! A recognized format does not imply executable support.
//!
//! Aggregate layouts are indexed in the executing body's owning module. Constructors
//! read fields in declaration order (payload order for an enum), taking the next
//! outgoing slot in each field's value bank. Empty bank bases must be zero, and
//! construction consumes the entire outgoing window like a call. Keep staged
//! references rooted through allocation. Caller-local indices are not object
//! identities: objects can cross module and retained-image boundaries.
//! `EnumTag` returns the zero-based variant ordinal as `u32`; `TestEnumVariant`
//! returns `bool`. A payload read must check the actual variant and trap on
//! mismatch, even for verified code, before reading a field or writing its destination.
//!
//! Static indices address the executing body's owning-module descriptors, not
//! storage in the supplier. Loads and stores may enter a lazy initializer;
//! both require a clean outgoing window. A cold store completes initialization
//! before committing its already-evaluated source. Earlier loads that ensure or
//! capture the static before the RHS are deliberate and must not be discarded.
//!
//! A generated closure starts with zero or more `CaptureRef/Scalar` declarations
//! in capture order, each naming the next local in its bank. They cannot be
//! branched to. Init captures before binding user parameters after each bank's
//! capture prefix; start execution after the declarations. `MakeClosure` takes
//! its inputs only from the staged captures and retains the selected generated
//! body. With a named local target both bases are zero and the value denotes the
//! current named application, not a retained body. `CallClosure` takes only
//! staged user arguments; the exact function type of its local receiver determines
//! the signature. Both instructions consume the entire outgoing window.
//!
//! `MakeArrayScalar/Ref` takes its exact element type from the destination's
//! array type; that type must agree with the opcode's bank. It reads staged elements in ascending
//! order; an empty array requires base zero. It consumes the entire outgoing
//! window. Keep staged refs rooted through allocation. Array indexing uses the
//! index register's exact integer width and signedness; a negative or out-of-bounds
//! index traps before any write. `StringPartsJoin` reads an exact `[String]` and
//! `String`, joins in array order, and requires checked byte sizing and cooperative
//! polling. `DisplayString` is only the checked builtin `Display(String)`: it
//! copies the unchanged UTF-8, preserving the one MiB formatting limit, the
//! formatting poll for inputs of at least 4096 bytes, and result allocation.
//! `FormatBuiltin` uses the same result ownership for exact builtin scalars and
//! Debug(String), requiring the checked Display or Debug declaration.
//! `HashValue` visits builtin values or combines already-selected member hashes
//! in source order. A symbolic variant tag may precede those member hashes.
//! `CallHelper` uses the caller's code lease for a checked module-owned helper.
//! Identity operations compare admitted object references without reading their fields.
//! String equality compares UTF-8 bytes, with bounded cancellation polling.
//! `StrConcatN` fuses dispatch, not the allocation contract: first construct
//! the exact `[String]` from consecutive staged fragments as `MakeArrayRef` would,
//! publish it to the array temporary and consume the outgoing window; then join
//! with the implicit empty separator using `StringPartsJoin` sizing, copying,
//! polling and allocation. Write the String destination only on join success.
//! The fused PC carries the common origin of both phases. Zero fragments require
//! base zero. `LoadString/LoadStringWide` use the executing body's constant table.
//!
//! `MakeResultErr` is reserved for the canonical reporting `Result::Err` and
//! captures the current origin with the new object. `MakeEnum` cannot build it.
//! Both origin-transfer opcodes require their exact private Result-module import
//! and exact Result applications. They must check that both values are the
//! expected `Err` variants before copying the original origin onto the replacement
//! and returning that replacement. Neither opcode is a generic native call.
//!
//! `MakeInterface` boxes a concrete receiver with the selected local table.
//! The verifier derives its bank from the applied receiver type and checks the
//! encoded bank. `UpcastInterface` selects the destination's exact ancestor view
//! of the same receiver. `CallInterface` consumes the outgoing user-argument
//! windows; `self` is never staged. Its checked contract identifies the exact
//! interface view and method slot. Dispatch passes the unboxed receiver to the
//! selected script target, including when calling an inherited method.
//!
//! See [`encode`] for width selection and [`decode_at`] for scanning boundaries.

use crate::program::SlotBank;
use kagari_exec::operations::LoopPredicate;
use kagari_types::{range::RangeKind, scalar::BuiltinType};
use std::fmt;
use thiserror::Error;

use self::{
    form::Form,
    numeric::NumericOp,
    read::{InstructionWords, for_loop_back_edge_origin_pc},
};

mod display;
mod form;
pub mod formatting;
pub mod hashing;
pub mod numeric;
pub mod read;

#[cfg(test)]
mod tests;

/// Maximum word count of one function, including prefixes and extensions.
pub const MAX_FUNCTION_WORDS: usize = i32::MAX as usize;
/// Largest 24-bit index carried by a constant or function operand.
pub const MAX_INDEX24: u32 = 0x00ff_ffff;
/// Largest body-local interface call index.
pub const MAX_INTERFACE_CONTRACT: u32 = u32::MAX >> read::INTERFACE_CONTRACT_SHIFT;
/// Maximum combined local and outgoing slots in one bank.
pub const MAX_BANK: usize = u16::MAX as usize;

/// Whether a register needs a `Wide` prefix.
pub fn needs_wide_register(register: u32) -> bool {
    register > u32::from(u8::MAX)
}

/// Whether a relative offset needs a long jump or branch form.
pub fn needs_long_jump(offset: i64) -> bool {
    i16::try_from(offset).is_err()
}

/// Whether an unconditional jump is the polling form, including self-loops.
pub fn is_back_edge_offset(offset: i64) -> bool {
    offset <= 0
}

pub(super) fn is_switch_type(ty: BuiltinType) -> bool {
    !matches!(
        ty,
        BuiltinType::Never | BuiltinType::F32 | BuiltinType::F64 | BuiltinType::String
    )
}

/// One raw architectural word, not necessarily an instruction start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct CompactOp(pub u32);

impl CompactOp {
    /// Reads one raw word in architectural byte order without validating it.
    pub const fn from_le_bytes(bytes: [u8; 4]) -> Self {
        Self(u32::from_le_bytes(bytes))
    }

    /// Writes one raw word in architectural byte order.
    pub const fn to_le_bytes(self) -> [u8; 4] {
        self.0.to_le_bytes()
    }
}

macro_rules! opcodes {
    ($($name:ident = $tag:literal : $form:ident),+ $(,)?) => {
        /// Exact primary opcode or the register-only `Wide` prefix.
        /// Discriminants are architectural tags; all unlisted bytes are reserved.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum Opcode {
            $($name = $tag,)+
        }

        impl Opcode {
            /// Fetch the typed tag and its framing bit together.
            #[inline]
            fn read_tag(tag: u8) -> Result<(Self, bool), DecodeError> {
                const TAGS: [Option<(Opcode, bool)>; 256] = {
                    let mut tags = [None; 256];
                    $(tags[$tag] = Some((Opcode::$name, Form::$form.has_extension()));)+
                    tags
                };
                TAGS[usize::from(tag)].ok_or(DecodeError::UnknownOpcode { tag })
            }

            fn form(self) -> Form {
                match self {
                    $(Self::$name => Form::$form,)+
                }
            }
        }

        impl fmt::Display for Opcode {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    $(Self::$name => f.write_str(stringify!($name)),)+
                }
            }
        }
    };
}

opcodes! {
    Wide           = 0x00: Prefix,
    LoadImmI       = 0x01: Imm16,
    LoadConst      = 0x02: Index16,
    LoadConstWide  = 0x03: Index24,
    MoveRef        = 0x04: Ab,
    MoveScalar     = 0x05: Ab,
    MoveToOutRef   = 0x06: Ab,
    MoveToOutScalar = 0x07: Ab,
    AddI32         = 0x08: Abc,
    SubI32         = 0x09: Abc,
    MulI32         = 0x0a: Abc,
    AddI64         = 0x0b: Abc,
    SubI64         = 0x0c: Abc,
    EqI32          = 0x0d: Abc,
    LtI32          = 0x0e: Abc,
    Jump           = 0x0f: Jump16,
    JumpBack       = 0x10: Jump16,
    JumpIfTrue     = 0x11: Branch16,
    JumpIfFalse    = 0x12: Branch16,
    JumpLong       = 0x13: Jump32,
    JumpBackLong   = 0x14: Jump32,
    JumpIfTrueLong = 0x15: Branch32,
    JumpIfFalseLong = 0x16: Branch32,
    Switch         = 0x17: Index16,
    CallDirect     = 0x18: Call,
    ReturnUnit     = 0x19: NoOperands,
    ReturnRef      = 0x1a: A,
    ReturnScalar   = 0x1b: A,
    Trap           = 0x1d: NoOperands,
    JumpIfLtI32    = 0x1e: CompareBranch,
    JumpIfLtI32Imm = 0x1f: CompareBranchImm,
    ForLoopI32     = 0x20: Loop,
    ForLoopI64     = 0x21: Loop,
    AddI32Imm      = 0x22: AluImm8,
    SubI32Imm      = 0x23: AluImm8,
    MulI32Imm      = 0x24: AluImm8,
    AddI64Imm      = 0x25: AluImm8,
    SubI64Imm      = 0x26: AluImm8,
    Await          = 0x27: Await,
    HostGetFieldScalar = 0x28: Field,
    HostGetFieldRef    = 0x29: Field,
    HostSetFieldScalar = 0x2a: Field,
    HostSetFieldRef    = 0x2b: Field,
    MakeFuture         = 0x2c: Call,
    MakeStruct         = 0x2d: Construct,
    MakeEnum           = 0x2e: Construct,
    GetStructFieldScalar = 0x2f: AggregateRead,
    GetStructFieldRef    = 0x30: AggregateRead,
    GetEnumPayloadScalar = 0x31: AggregateRead,
    GetEnumPayloadRef    = 0x32: AggregateRead,
    EnumTag              = 0x33: AggregateRead,
    TestEnumVariant      = 0x34: AggregateRead,
    LoadStaticScalar     = 0x35: Index16,
    LoadStaticRef        = 0x36: Index16,
    StoreStaticScalar    = 0x37: Index16,
    StoreStaticRef       = 0x38: Index16,
    MakeClosure          = 0x39: Call,
    CallClosure          = 0x3a: CallClosure,
    CaptureRef           = 0x3b: A,
    CaptureScalar        = 0x3c: A,
    MakeCellScalar       = 0x3d: Ab,
    MakeCellRef          = 0x3e: Ab,
    ReadCellScalar       = 0x3f: Ab,
    ReadCellRef          = 0x40: Ab,
    WriteCellScalar      = 0x41: Ab,
    WriteCellRef         = 0x42: Ab,
    MakeArrayScalar      = 0x43: Array,
    StringPartsJoin      = 0x44: Abc,
    LoadString           = 0x45: Index16,
    LoadStringWide       = 0x46: Index24,
    ArrayGetScalar       = 0x47: Abc,
    ArrayGetRef          = 0x48: Abc,
    ArraySetScalar       = 0x49: Abc,
    ArraySetRef          = 0x4a: Abc,
    MakeErrResidual      = 0x4b: ResultOrigin,
    ForwardErrOrigin     = 0x4c: ResultOrigin,
    MakeResultErr        = 0x4d: Construct,
    MakeInterface        = 0x4e: MakeInterface,
    CallInterface        = 0x4f: CallInterface,
    LtI64                = 0x50: Abc,
    DisplayString        = 0x51: Ab,
    StrConcatN           = 0x52: Concat,
    SetStructFieldScalar = 0x53: StructFieldWrite,
    SetStructFieldRef    = 0x54: StructFieldWrite,
    ArrayRepeatScalar    = 0x55: Abc,
    MakeArrayRef         = 0x56: Array,
    ArrayRepeatRef       = 0x57: Abc,
    NumericUnary         = 0x58: NumericUnary,
    NumericConvert       = 0x59: NumericUnary,
    NumericBinary        = 0x5a: NumericBinary,
    MakeTuple            = 0x5b: Construct,
    GetTupleFieldScalar  = 0x5c: Field,
    GetTupleFieldRef     = 0x5d: Field,
    CallNative           = 0x5e: Call,
    MakeRange            = 0x5f: MakeRange,
    RangeBound           = 0x60: RangeBound,
    UpcastInterface      = 0x61: Ab,
    FormatBuiltin        = 0x62: Abc,
    IdentityEq           = 0x63: Abc,
    IdentityNotEq        = 0x64: Abc,
    StringEq             = 0x65: Abc,
    StringNotEq          = 0x66: Abc,
    HashValue            = 0x67: Abc,
    CallHelper           = 0x68: Call,
    RemI32Imm            = 0x69: AluImm32,
    NumericBinaryImm     = 0x6a: NumericImm,
    ForLoopNeI32         = 0x6b: Loop,
    ForLoopNeI64         = 0x6c: Loop,
    JumpIfEqI32          = 0x6d: CompareBranch,
}

impl Opcode {
    /// The exact update width and continuation test of a counted loop.
    #[inline]
    pub fn loop_control(self) -> Option<(BuiltinType, LoopPredicate)> {
        Some(match self {
            Self::ForLoopI32 => (BuiltinType::I32, LoopPredicate::Less),
            Self::ForLoopI64 => (BuiltinType::I64, LoopPredicate::Less),
            Self::ForLoopNeI32 => (BuiltinType::I32, LoopPredicate::NotEqual),
            Self::ForLoopNeI64 => (BuiltinType::I64, LoopPredicate::NotEqual),
            _ => return None,
        })
    }

    pub(super) fn is_static_access(self) -> bool {
        matches!(
            self,
            Self::LoadStaticScalar
                | Self::LoadStaticRef
                | Self::StoreStaticScalar
                | Self::StoreStaticRef
        )
    }

    fn select_width(self, operands: Operands) -> Self {
        let (offset, long) = match (self, operands) {
            (Self::LoadConst, Operands::Index { index, .. }) if u16::try_from(index).is_err() => {
                return Self::LoadConstWide;
            }
            (Self::LoadString, Operands::Index { index, .. }) if u16::try_from(index).is_err() => {
                return Self::LoadStringWide;
            }
            (Self::Jump, Operands::Jump { offset }) => (offset, Self::JumpLong),
            (Self::JumpBack, Operands::Jump { offset }) => (offset, Self::JumpBackLong),
            (Self::JumpIfTrue, Operands::Branch { offset, .. }) => (offset, Self::JumpIfTrueLong),
            (Self::JumpIfFalse, Operands::Branch { offset, .. }) => (offset, Self::JumpIfFalseLong),
            _ => return self,
        };
        if needs_long_jump(offset) { long } else { self }
    }
}

/// Result bank and local destination for calls and `Await`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultSlot {
    Unit,
    Scalar(u32),
    Ref(u32),
}

/// Member selection in a caller-local aggregate layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateMember {
    Field(u32),
    Payload { variant: u32, field: u32 },
    Tag,
    Variant(u32),
}

/// Logical operand forms accepted by [`encode`] and returned by [`decode_at`].
///
/// The opcode determines register banks and table IDs. Inputs are wider than
/// their architectural lanes so the encoder can diagnose overflow before
/// narrowing. `Index` covers constant loads, `Switch`, and the four static
/// access opcodes. `Jump` and `Branch` cover both short and long forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operands {
    None,
    A {
        a: u32,
    },
    Ab {
        a: u32,
        b: u32,
    },
    Abc {
        a: u32,
        b: u32,
        c: u32,
    },
    Imm {
        dst: u32,
        imm: i32,
    },
    AluImm {
        dst: u32,
        lhs: u32,
        imm: i32,
    },
    NumericImm {
        dst: u32,
        lhs: u32,
        imm: i8,
        op: NumericOp,
    },
    Numeric {
        dst: u32,
        lhs: u32,
        rhs: Option<u32>,
        op: NumericOp,
    },
    Index {
        reg: u32,
        index: u32,
    },
    Jump {
        offset: i64,
    },
    Branch {
        condition: u32,
        offset: i64,
    },
    CallDirect {
        ref_base: u32,
        scalar_base: u32,
        result: ResultSlot,
        target: u32,
    },
    CallNative {
        ref_base: u32,
        scalar_base: u32,
        result: ResultSlot,
        import: u32,
    },
    /// Generated closure capture windows or a capture-free named function value.
    MakeClosure {
        ref_base: u32,
        scalar_base: u32,
        dst: u32,
        target: u32,
    },
    /// Explicit local ref receiver; the outgoing windows contain user arguments only.
    CallClosure {
        receiver: u32,
        ref_base: u32,
        scalar_base: u32,
        result: ResultSlot,
    },
    /// Exact concrete receiver with a checked bank and an owning-module vtable.
    MakeInterface {
        dst: u32,
        receiver: u32,
        bank: SlotBank,
        table: u32,
    },
    /// Explicit boxed ref receiver; only user arguments use the outgoing banks.
    CallInterface {
        receiver: u32,
        ref_base: u32,
        scalar_base: u32,
        result: ResultSlot,
        contract: u32,
    },
    /// Capture-window bases, a local ref destination, and a resume `FunctionRef` index.
    MakeFuture {
        ref_base: u32,
        scalar_base: u32,
        dst: u32,
        target: u32,
    },
    CompareBranch {
        lhs: u32,
        rhs: u32,
        invert: bool,
        offset: i64,
    },
    CompareBranchImm {
        lhs: u32,
        imm: i32,
        invert: bool,
        offset: i64,
    },
    ForLoop {
        index: u32,
        limit: u32,
        step: i32,
        offset: i64,
    },
    Await {
        future: u32,
        result: ResultSlot,
    },
    /// Host field table index and registers. `receiver` is always a ref;
    /// `value` is a destination for a get and a source for a set.
    Field {
        receiver: u32,
        value: u32,
        field: u32,
    },
    /// An array destination and consecutive elements in the opcode's outgoing bank.
    MakeArray {
        dst: u32,
        base: u32,
        count: u32,
    },
    /// In-order staged String fragments, with a rooted array temporary between phases.
    StrConcatN {
        dst: u32,
        base: u32,
        array: u32,
        count: u32,
    },
    /// Two exact Result operands, a ref destination and the owning-module import.
    ResultOrigin {
        dst: u32,
        original: u32,
        replacement: u32,
        import: u32,
    },
    /// Outgoing field windows and a local ref destination. `variant` is present
    /// for `MakeEnum` and `MakeResultErr`; `layout` indexes the owning-module table.
    Construct {
        ref_base: u32,
        scalar_base: u32,
        dst: u32,
        layout: u32,
        variant: Option<u32>,
    },
    /// Local scalar endpoints, present exactly as specified by `kind`.
    MakeRange {
        dst: u32,
        start: Option<u32>,
        end: Option<u32>,
        kind: RangeKind,
    },
    /// Fixed Core native import with its exact owning-module Bound layout.
    RangeBound {
        dst: u32,
        range: u32,
        upper: u32,
        import: u32,
        layout: u32,
    },
    MakeTuple {
        ref_base: u32,
        scalar_base: u32,
        dst: u32,
    },
    TupleField {
        receiver: u32,
        dst: u32,
        field: u32,
    },
    StructFieldWrite {
        receiver: u32,
        src: u32,
        layout: u32,
        field: u32,
    },
    /// Local ref receiver, local destination, and a member of the named layout.
    AggregateRead {
        receiver: u32,
        dst: u32,
        layout: u32,
        member: AggregateMember,
    },
}

/// Emission failures determined by the word grammar alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EncodeError {
    /// The compiler can attach the source origin when reporting this limit.
    #[error("CompileLimitExceeded: {resource} must be in {min}..={limit}")]
    CompileLimitExceeded {
        resource: &'static str,
        min: i64,
        limit: usize,
    },
    #[error("operand form does not match {opcode}")]
    OperandMismatch { opcode: Opcode },
    #[error("Wide is emitted only as a register prefix")]
    PrefixOnly,
}

/// Malformed words or an out-of-range word position, not executable verification errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DecodeError {
    #[error("function has {len} words, exceeding the compact word limit")]
    FunctionTooLong { len: usize },
    #[error("no instruction word at PC {pc}")]
    MissingInstruction { pc: usize },
    #[error("unknown or reserved primary opcode {tag:#04x}")]
    UnknownOpcode { tag: u8 },
    #[error("Wide has no following primary word")]
    TrailingWide,
    #[error("Wide cannot prefix another Wide")]
    ChainedWide,
    #[error("Wide does not extend any register")]
    RedundantWide,
    #[error("{opcode} is missing its extension word")]
    MissingExtension { opcode: Opcode },
    #[error("nonzero unused lane {lane} (Wide: {wide})")]
    DirtyLane { lane: char, wide: bool },
    #[error("reserved extension bits are set for {opcode}")]
    ReservedExtensionBits { opcode: Opcode },
    #[error("invalid flags {flags:#04x} for {opcode}")]
    InvalidFlags { opcode: Opcode, flags: u8 },
}

/// Word span for a single encoded instruction (one to three words).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodedInstruction {
    words: [CompactOp; 3],
    len: usize,
}

impl EncodedInstruction {
    /// Words in stream order: optional `Wide`, primary, optional extension.
    pub fn as_words(&self) -> &[CompactOp] {
        &self.words[..self.len]
    }
}

/// One structurally decoded instruction. PCs count words, not bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedInstruction {
    /// Logical start: the `Wide` prefix PC when present, otherwise the primary PC.
    pub start_pc: usize,
    /// First PC after the whole instruction, including any prefix or extension.
    pub next_pc: usize,
    /// The actual primary opcode, including any explicit long form.
    pub opcode: Opcode,
    pub operands: Operands,
}

impl DecodedInstruction {
    /// Origin key for the taken back-edge poll of a decoded `ForLoop`.
    /// This is the offset extension's word PC, not an executable start.
    pub fn for_loop_back_edge_origin_pc(self) -> Option<usize> {
        for_loop_back_edge_origin_pc(self.opcode, self.next_pc)
    }

    /// Offset base for all relative transfers, including `Switch` table entries.
    /// Returns `None` for instructions that do not carry relative targets.
    pub fn branch_offset_base(self) -> Option<usize> {
        (self.opcode == Opcode::Switch || self.opcode.form().is_relative()).then_some(self.start_pc)
    }
}

/// Checks the aggregate word count before a function stream is emitted.
pub fn check_function_word_count(len: usize) -> Result<(), EncodeError> {
    if len > MAX_FUNCTION_WORDS {
        return Err(EncodeError::CompileLimitExceeded {
            resource: "compact function words",
            min: 0,
            limit: MAX_FUNCTION_WORDS,
        });
    }
    Ok(())
}

/// Encodes one instruction, checking the operand form and every field width.
///
/// Short jump/branch opcodes are promoted when the offset does not fit `i16`,
/// and `LoadConst` or `LoadString` is promoted when its index does not fit `u16`.
/// Explicit long and wide constant opcodes retain their requested width even for small
/// operands. `Wide` is inserted exactly when a register needs a high byte.
/// Other overflow returns [`EncodeError::CompileLimitExceeded`].
///
/// ```
/// use kagari_bytecode::word::{Opcode, Operands, decode_at, encode};
///
/// let words = encode(Opcode::JumpIfTrue, Operands::Branch { condition: 256, offset: -40_000 })?;
/// let branch = decode_at(words.as_words(), 0)?;
/// assert_eq!(branch.opcode, Opcode::JumpIfTrueLong);
/// assert_eq!(branch.branch_offset_base(), Some(0));
/// assert_eq!(branch.next_pc, 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn encode(opcode: Opcode, operands: Operands) -> Result<EncodedInstruction, EncodeError> {
    let opcode = opcode.select_width(operands);
    opcode.form().encode(opcode, operands)
}

/// Decodes one instruction at a supplied logical start PC.
///
/// Start at PC 0 and advance with [`DecodedInstruction::next_pc`] to enumerate
/// the legal instruction starts. An isolated call cannot distinguish an
/// interior word that happens to look like an opcode; a verifier must collect
/// starts with that scan before validating branch or `Switch` targets. This
/// API does not check target direction or validity, exact register types,
/// register or table bounds, call signatures, window use, or whether the
/// opcode is executable yet.
pub fn decode_at(words: &[CompactOp], pc: usize) -> Result<DecodedInstruction, DecodeError> {
    check_function_word_count(words.len())
        .map_err(|_| DecodeError::FunctionTooLong { len: words.len() })?;
    let words = InstructionWords::at(words, pc)?;
    let opcode = words.opcode;
    let operands = opcode
        .form()
        .decode(opcode, words.lanes, words.wide, words.extension())?;
    Ok(DecodedInstruction {
        start_pc: pc,
        next_pc: words.next_pc,
        opcode,
        operands,
    })
}
