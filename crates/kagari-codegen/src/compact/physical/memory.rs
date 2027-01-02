//! Managed register and memory operations. A transfer can invalidate every
//! address. The lowering owns the complete check and commit sequence.
use super::{Bin, Emit, Math, width};
use crate::{compact::invalid, diagnostic::BackendCompileError};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{CallArgs, JitBody, JitSlot, ScalarSnapshot},
    layout::TargetLayout,
    numeric_exec::payload::comparison::Comparison,
};

/// Physical alias classes. A wide element's payload is byte aligned.
#[derive(Clone, Copy)]
pub enum Area {
    Header,
    Field,
    Roots,
    Elements,
    Unaligned,
}

#[derive(Clone, Copy)]
pub struct Load {
    pub area: Area,
    pub offset: i32,
    pub bits: u32,
}

#[derive(Clone, Copy)]
pub struct Effect {
    pub pc: usize,
    pub inputs: [JitSlot; 3],
    pub output: JitSlot,
}

impl Effect {
    pub(super) fn new(pc: usize, inputs: &[JitSlot], output: JitSlot) -> Self {
        let mut slots = [JitSlot::Empty; 3];
        slots[..inputs.len()].copy_from_slice(inputs);
        Self {
            pc,
            inputs: slots,
            output,
        }
    }
}

/// A deferred root and a staged operand have distinct snapshot lifetimes.
#[derive(Clone, Copy)]
pub enum Receiver {
    Local(u32),
    Window(CallArgs),
}

pub enum Recovery<M> {
    /// Only a physical implementation is available.
    Always,
    /// A storage check missed. Runtime may successfully complete the access.
    Retry(M),
    /// The exact ordinal contradicts the requested variant. Runtime owns the diagnostic.
    Inactive(M),
}

pub trait Memory: Emit {
    type Miss: Copy;

    fn body(&self) -> &JitBody;

    fn target(&self) -> TargetLayout {
        TargetLayout::NATIVE64
    }

    fn direct_heap(&self) -> bool;

    fn direct_window(&self) -> bool;

    fn consume(
        &mut self,
        pc: usize,
        args: CallArgs,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError>;

    fn retire(&mut self) -> Result<(), BackendCompileError>;

    fn root(&mut self, id: u32) -> Result<Self::V, BackendCompileError>;

    fn set_root(&mut self, id: u32, word: Self::V) -> Result<(), BackendCompileError>;

    /// Optional SSA projections of a reference-free immediate. The canonical
    /// word remains the only representation for publication and unknown uses.
    fn bind_immediate(&mut self, _id: u32, _fields: [Self::V; 2]) {}

    fn immediate(&self, _id: u32) -> Option<[Self::V; 2]> {
        None
    }

    fn root_arg(&mut self, args: CallArgs, index: u16) -> Result<Self::V, BackendCompileError>;

    fn bound_length(&mut self, owner: Receiver) -> Result<Option<Self::V>, BackendCompileError>;

    fn address(
        &mut self,
        pc: usize,
        base: Self::V,
        start: i32,
        index: Self::V,
        stride: usize,
    ) -> Self::V;

    fn load(&mut self, ptr: Self::V, load: Load) -> Self::V;

    fn store(&mut self, ptr: Self::V, offset: i32, area: Area, value: Self::V);

    /// Emit noncollecting metadata effects. Cold placement is a backend hint.
    fn when(&mut self, condition: Self::V, cold: bool, emit: impl FnOnce(&mut Self));

    /// Append an old, as yet unrecorded parent. There is no replay edge.
    fn remember(&mut self, parent: Self::V);

    /// Branch around a load from a possibly immediate word. Extend to one word.
    fn load_or(&mut self, condition: Self::V, ptr: Self::V, load: Load, other: Self::V) -> Self::V;

    fn cold(&mut self) -> Self::Miss;

    fn require(&mut self, condition: Self::V, miss: Self::Miss);

    fn effect_at(
        &mut self,
        miss: Recovery<Self::Miss>,
        effect: Effect,
    ) -> Result<(), BackendCompileError>;
}

pub(super) fn scalar_arg(
    snapshot: ScalarSnapshot,
    body: &JitBody,
    index: u16,
) -> Result<u32, BackendCompileError> {
    if index < snapshot.count
        && let Some(&id) = body
            .ssa
            .operands
            .get(snapshot.first as usize + usize::from(index))
    {
        return Ok(id);
    }
    Err(invalid("missing staged scalar"))
}

pub(super) fn bits<B: Emit>(b: &mut B, src: u32) -> Result<B::V, BackendCompileError> {
    let (ty, value) = b.read_bits(src)?;
    Ok(b.resize(value, 64, ty == ValueType::I32))
}

pub(super) fn write<B: Memory>(
    b: &mut B,
    dst: u32,
    value: B::V,
    signed: bool,
) -> Result<(), BackendCompileError> {
    let (ty, value) = decode(b, dst, value, signed)?;
    b.define(dst, ty, value)
}

pub(super) fn decode<B: Memory>(
    b: &mut B,
    dst: u32,
    value: B::V,
    signed: bool,
) -> Result<(ValueType, B::V), BackendCompileError> {
    let ty = b
        .body()
        .value_type(dst)
        .ok_or_else(|| invalid("missing scalar destination"))?;
    let value = b.resize(value, width(ty)?, signed);
    Ok((ty, b.decode_bits(ty, value)?))
}

pub(super) fn bin<B: Emit>(b: &mut B, op: Bin, x: B::V, y: i64) -> B::V {
    let n = b.int(64, y);
    b.bin(op, x, n)
}

pub(super) fn add<B: Emit>(b: &mut B, x: B::V, n: i64) -> B::V {
    bin(b, Bin::Arithmetic(Math::Add), x, n)
}

pub(super) fn cmp<B: Emit>(b: &mut B, op: Comparison, x: B::V, y: i64) -> B::V {
    let n = b.int(64, y);
    b.cmp(op, false, x, n)
}
