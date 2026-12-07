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
//! | `Add/Sub/MulI32`, `Add/SubI64`, `Eq/LtI32` | scalar dst, lhs, rhs (`ABC`) | — |
//! | `Add/Sub/MulI32Imm`, `Add/SubI64Imm` | scalar dst, lhs, signed `i8` | — |
//! | `Jump`, `JumpBack`, `JumpIfTrue/False` | 0 or scalar condition, signed `i16` in B:C (`AsBx`) | — |
//! | `JumpLong`, `JumpBackLong`, `JumpIfTrueLong/FalseLong` | 0 or scalar condition, 0, 0 | signed `i32` offset |
//! | `CallDirect` | ref base, scalar base, return register or 0 | `[return kind:8][target index:24]` |
//! | `MakeFuture` | ref capture base, scalar capture base, ref dst | `[2:8][resume FunctionRef:24]` |
//! | `ReturnRef/Scalar` | return register, 0, 0 | — |
//! | `ReturnUnit`, `Poll`, `Trap` | 0, 0, 0 | — |
//! | `JumpIfLtI32`, `JumpIfLtI32Imm` | scalar lhs, scalar rhs or signed `i8`, flags | signed `i32` offset |
//! | `ForLoopI32/I64` | scalar index, scalar limit, signed `i8` step | signed `i32` offset |
//! | `Await` | future ref, result register or 0, result kind | — |
//! | `HostGetFieldScalar/Ref`, `HostSetFieldScalar/Ref` | receiver ref, value dst (get) or src (set) in the opcode's bank, 0 | `[0:16][field table index:16]` |
//!
//! In `ABx` and `AsBx`, B contains the low byte and C the high byte. The
//! return/result kind is `0` Unit, `1` Scalar, `2` Ref; Unit leaves its register
//! lane unused. Only a signature can determine which `CallDirect` argument or
//! `MakeFuture` capture bases are unused. Compare-branch flags are `0` for branch
//! on true (`lhs < rhs`), `1` for branch on false, and all other values are reserved.
//! Compare-branch and loop fusions are planned for RE01, immediate arithmetic
//! for MC03 Slice 2, and `Await` and `MakeFuture` for async consumers. A recognized
//! format does not imply executable support. Closure and interface calls have no tags.
//!
//! See [`encode`] for width selection and [`decode_at`] for scanning boundaries.

use std::fmt;

use thiserror::Error;

use self::form::Form;

mod display;
mod form;

#[cfg(test)]
mod tests;

/// Maximum word count of one function, including prefixes and extensions.
pub const MAX_FUNCTION_WORDS: usize = i32::MAX as usize;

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
            fn from_tag(tag: u8) -> Result<Self, DecodeError> {
                match tag {
                    $($tag => Ok(Self::$name),)+
                    _ => Err(DecodeError::UnknownOpcode { tag }),
                }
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
    Poll           = 0x1c: NoOperands,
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
}

impl Opcode {
    fn select_width(self, operands: Operands) -> Self {
        let (offset, long) = match (self, operands) {
            (Self::LoadConst, Operands::Index { index, .. }) if u16::try_from(index).is_err() => {
                return Self::LoadConstWide;
            }
            (Self::Jump, Operands::Jump { offset }) => (offset, Self::JumpLong),
            (Self::JumpBack, Operands::Jump { offset }) => (offset, Self::JumpBackLong),
            (Self::JumpIfTrue, Operands::Branch { offset, .. }) => (offset, Self::JumpIfTrueLong),
            (Self::JumpIfFalse, Operands::Branch { offset, .. }) => (offset, Self::JumpIfFalseLong),
            _ => return self,
        };
        if i16::try_from(offset).is_err() {
            long
        } else {
            self
        }
    }
}

/// Result bank and local destination for `CallDirect` and `Await`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultSlot {
    Unit,
    Scalar(u32),
    Ref(u32),
}

/// Logical operand forms accepted by [`encode`] and returned by [`decode_at`].
///
/// The opcode determines register banks and table IDs. Inputs are wider than
/// their architectural lanes so the encoder can diagnose overflow before
/// narrowing. `Index` covers `LoadConst`, `LoadConstWide`, and `Switch`;
/// `Jump` and `Branch` each cover both short and long forms.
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
/// and `LoadConst` is promoted when its index does not fit `u16`. Explicit long
/// and `LoadConstWide` opcodes retain their requested width even for small
/// operands. `Wide` is inserted exactly when a register needs a high byte.
/// Other overflow returns [`EncodeError::CompileLimitExceeded`].
///
/// ```
/// use kagari_bytecode::compact::word::{Opcode, Operands, decode_at, encode};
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
    let first = *words
        .get(pc)
        .ok_or(DecodeError::MissingInstruction { pc })?;
    let opcode = Opcode::from_tag(first.to_le_bytes()[0])?;
    let (opcode, primary_pc, primary, prefix) = if opcode == Opcode::Wide {
        let primary_pc = pc + 1;
        let primary = *words.get(primary_pc).ok_or(DecodeError::TrailingWide)?;
        let opcode = Opcode::from_tag(primary.to_le_bytes()[0])?;
        if opcode == Opcode::Wide {
            return Err(DecodeError::ChainedWide);
        }
        (opcode, primary_pc, primary, Some(first))
    } else {
        (opcode, pc, first, None)
    };
    let form = opcode.form();
    let mut next_pc = primary_pc + 1;
    let extension = if form.has_extension() {
        let word = *words
            .get(next_pc)
            .ok_or(DecodeError::MissingExtension { opcode })?;
        next_pc += 1;
        word.0
    } else {
        0
    };
    let operands = form.decode(opcode, primary, prefix, extension)?;
    Ok(DecodedInstruction {
        start_pc: pc,
        next_pc,
        opcode,
        operands,
    })
}
