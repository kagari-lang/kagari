//! Bundled providers for the UTF-8 StringBuilder backed by one U8 lane.

use kagari_types::scalar::BuiltinType;

use crate::{
    native::{
        binding::{NativeFault, storage::GenericLane},
        bundled::{CompactBinding, StorageBinding},
        generic::{GenericNativeFn, GenericParam, GenericResult},
        managed::NativeTarget,
        payload::NativeData,
    },
    vm::native::generic::{GenericCtx, GenericOutput},
};

#[derive(Clone, Copy, Debug)]
struct BuilderData;

// SAFETY: the zero-sized marker owns no Rust allocations or traced edges.
unsafe impl NativeData for BuilderData {}

const TARGET: NativeTarget = NativeTarget::new("kagari-alloc", &["string"], "StringBuilder");

const BUILDER: GenericParam = GenericParam::Managed {
    target: TARGET,
    arguments: &[],
};

const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const STR: GenericParam = GenericParam::Builtin(BuiltinType::String);
const UNIT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));

pub(crate) fn storage() -> StorageBinding {
    StorageBinding::generic::<BuilderData>(TARGET, &[GenericLane::Scalar(BuiltinType::U8)])
}

pub(crate) fn methods() -> [(&'static str, CompactBinding); 8] {
    [
        ("new", CompactBinding::generic::<New<false>>()),
        ("with_capacity", CompactBinding::generic::<New<true>>()),
        ("push_str", CompactBinding::generic::<PushStr>()),
        ("push_char", CompactBinding::generic::<PushChar>()),
        ("len", CompactBinding::generic::<Len>()),
        ("is_empty", CompactBinding::generic::<IsEmpty>()),
        ("clear", CompactBinding::generic::<Clear>()),
        ("to_string", CompactBinding::generic::<Snapshot>()),
    ]
}

struct New<const RESERVED: bool>;

impl<const RESERVED: bool> GenericNativeFn for New<RESERVED> {
    const PARAMETERS: &'static [GenericParam] = if RESERVED { &[U64] } else { &[] };
    const RESULT: GenericResult = GenericResult::Value(BUILDER);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let capacity = if RESERVED {
            let value = cx.arg(0)?;
            cx.read_scalar::<u64>(&value)?
        } else {
            0
        };
        let owner = cx.builder_with_capacity(BuilderData, capacity)?;
        Ok(GenericOutput::Value(owner))
    }
}

struct PushStr;

impl GenericNativeFn for PushStr {
    const PARAMETERS: &'static [GenericParam] = &[BUILDER, STR];
    const RESULT: GenericResult = UNIT;

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        let source = cx.arg(1)?;
        let output = cx.scalar(())?;
        cx.builder_append_string::<BuilderData>(&owner, &source)?;
        Ok(GenericOutput::Value(output))
    }
}

struct PushChar;

impl GenericNativeFn for PushChar {
    const PARAMETERS: &'static [GenericParam] =
        &[BUILDER, GenericParam::Builtin(BuiltinType::Char)];
    const RESULT: GenericResult = UNIT;

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        let value = cx.arg(1)?;
        let ch = cx.read_scalar(&value)?;
        let output = cx.scalar(())?;
        cx.builder_append_char::<BuilderData>(&owner, ch)?;
        Ok(GenericOutput::Value(output))
    }
}

struct Len;

impl GenericNativeFn for Len {
    const PARAMETERS: &'static [GenericParam] = &[BUILDER];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        let lane = cx.lane(&owner, 0)?;
        let len = cx.len::<BuilderData>(&owner, lane)?;
        Ok(GenericOutput::Value(cx.scalar(len as u64)?))
    }
}

struct IsEmpty;

impl GenericNativeFn for IsEmpty {
    const PARAMETERS: &'static [GenericParam] = &[BUILDER];
    const RESULT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool));

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        let lane = cx.lane(&owner, 0)?;
        let empty = cx.len::<BuilderData>(&owner, lane)? == 0;
        Ok(GenericOutput::Value(cx.scalar(empty)?))
    }
}

struct Clear;

impl GenericNativeFn for Clear {
    const PARAMETERS: &'static [GenericParam] = &[BUILDER];
    const RESULT: GenericResult = UNIT;

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        let lane = cx.lane(&owner, 0)?;
        let output = cx.scalar(())?;
        let len = cx.len::<BuilderData>(&owner, lane)?;
        cx.check_cancel()?;
        if len != 0 {
            // No allocation or reentry can invalidate this checked lane after
            // marking its revision. Clearing retains the U8 block.
            cx.mark_structural::<BuilderData>(&owner)?;
        }
        cx.clear::<BuilderData>(&owner, lane)?;
        Ok(GenericOutput::Value(output))
    }
}

struct Snapshot;

impl GenericNativeFn for Snapshot {
    const PARAMETERS: &'static [GenericParam] = &[BUILDER];
    const RESULT: GenericResult = GenericResult::Value(STR);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        Ok(GenericOutput::Value(
            cx.builder_snapshot::<BuilderData>(&owner)?,
        ))
    }
}
