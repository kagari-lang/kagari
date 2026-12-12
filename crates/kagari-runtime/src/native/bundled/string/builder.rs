//! Bundled providers for the UTF-8 StringBuilder backed by one U8 lane.

use kagari_types::scalar::BuiltinType;

use crate::{
    native::{
        binding::storage::GenericLane,
        bundled::StorageBinding,
        generic::{GenericAdapter, GenericParam, GenericResult},
        managed::NativeTarget,
        payload::NativeData,
    },
    vm::native::generic::GenericOutput,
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

pub(crate) fn methods() -> [(&'static str, GenericAdapter); 8] {
    [
        ("new", new::<false>()),
        ("with_capacity", new::<true>()),
        ("push_str", push_str()),
        ("push_char", push_char()),
        ("len", len()),
        ("is_empty", is_empty()),
        ("clear", clear()),
        ("to_string", snapshot()),
    ]
}

fn new<const RESERVED: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        if RESERVED { &[U64] } else { &[] },
        GenericResult::Value(BUILDER),
        |cx| {
            let capacity = if RESERVED {
                cx.scalar_arg::<u64>(0)?
            } else {
                0
            };
            let owner = cx.builder_with_capacity(BuilderData, capacity)?;
            Ok(GenericOutput::Value(owner))
        },
    )
}

fn push_str() -> GenericAdapter {
    GenericAdapter::plain(&[BUILDER, STR], UNIT, |cx| {
        let owner = cx.arg(0)?;
        let source = cx.arg(1)?;
        let output = cx.scalar(())?;
        cx.builder_append_string::<BuilderData>(&owner, &source)?;
        Ok(GenericOutput::Value(output))
    })
}

fn push_char() -> GenericAdapter {
    GenericAdapter::plain(
        &[BUILDER, GenericParam::Builtin(BuiltinType::Char)],
        UNIT,
        |cx| {
            let owner = cx.arg(0)?;
            let ch = cx.scalar_arg::<char>(1)?;
            let output = cx.scalar(())?;
            cx.builder_append_char::<BuilderData>(&owner, ch)?;
            Ok(GenericOutput::Value(output))
        },
    )
}

fn len() -> GenericAdapter {
    GenericAdapter::plain(&[BUILDER], GenericResult::Value(U64), |cx| {
        let owner = cx.arg(0)?;
        let owner = cx.bind_storage::<BuilderData>(&owner, 1)?;
        let len = cx.len(&owner, 0)?;
        Ok(GenericOutput::Value(cx.scalar(len as u64)?))
    })
}

fn is_empty() -> GenericAdapter {
    GenericAdapter::plain(
        &[BUILDER],
        GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool)),
        |cx| {
            let owner = cx.arg(0)?;
            let owner = cx.bind_storage::<BuilderData>(&owner, 1)?;
            let empty = cx.len(&owner, 0)? == 0;
            Ok(GenericOutput::Value(cx.scalar(empty)?))
        },
    )
}

fn clear() -> GenericAdapter {
    GenericAdapter::plain(&[BUILDER], UNIT, |cx| {
        let owner = cx.arg(0)?;
        let owner = cx.bind_storage::<BuilderData>(&owner, 1)?;
        let output = cx.scalar(())?;
        let len = cx.len(&owner, 0)?;
        cx.check_cancel()?;
        if len != 0 {
            cx.clear_rows(&owner)?;
        }
        Ok(GenericOutput::Value(output))
    })
}

fn snapshot() -> GenericAdapter {
    GenericAdapter::plain(&[BUILDER], GenericResult::Value(STR), |cx| {
        let owner = cx.arg(0)?;
        Ok(GenericOutput::Value(
            cx.builder_snapshot::<BuilderData>(&owner)?,
        ))
    })
}
