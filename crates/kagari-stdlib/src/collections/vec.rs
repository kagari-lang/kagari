//! Native lane operations for the authored `Vec<T>`.

mod debug;
mod equality;
mod sort;

use kagari_runtime::{
    compact::{
        BoundStorage, GenericAdapter, GenericCtx, GenericLane, GenericOutput, GenericParam,
        GenericResult, GenericValue, NativeFault, NativeTarget,
    },
    native::bundled::{Binding, NativeModule, StorageBinding},
};
use kagari_types::scalar::BuiltinType;

use super::{UNIT, mutation_result};

const VEC_IMPL: &str = "impl<T> Vec<T>";
const LIST_IMPL: &str = "impl<T> List<T> for Vec<T>";
const MUTABLE_LIST_IMPL: &str = "impl<T> MutableList<T> for Vec<T>";
const VEC_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "Vec");
const VEC: GenericParam = GenericParam::Managed {
    target: VEC_TARGET,
    arguments: &[0],
};
const ITEM: GenericParam = GenericParam::TypeParam(0);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const BOOL: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool));
const OPTIONAL_ITEM: GenericResult = GenericResult::Option(ITEM);
const BOUNDS: NativeFault = NativeFault::Failed("Vec index out of bounds");
const CAPACITY: NativeFault = NativeFault::Failed("Vec capacity does not fit the machine");

pub(super) fn register(m: &mut NativeModule) {
    m.storage(StorageBinding::generic::<()>(
        VEC_TARGET,
        &[GenericLane::TypeParam(0)],
    ));
    m.extend([
        debug::binding(),
        equality::binding(),
        Binding::function("vec_revision", revision()),
        Binding::function("vec_at_revision", at_revision()),
        Binding::method(VEC_IMPL, "new", new()),
        Binding::method(VEC_IMPL, "from", from_array()),
        Binding::method(VEC_IMPL, "len", len()),
        Binding::method(VEC_IMPL, "is_empty", is_empty()),
        Binding::method(VEC_IMPL, "get", get()),
        Binding::method(VEC_IMPL, "push", push::<true>()),
        Binding::method(VEC_IMPL, "pop", pop()),
        Binding::method(VEC_IMPL, "set", set()),
        Binding::method(VEC_IMPL, "swap", swap()),
        Binding::method(VEC_IMPL, "insert", insert::<true>()),
        Binding::method(VEC_IMPL, "remove", remove()),
        Binding::method(VEC_IMPL, "clear", clear()),
        Binding::method(VEC_IMPL, "reserve", reserve()),
        Binding::method("impl<T> Index<u64> for Vec<T>", "index", index()),
        Binding::method(LIST_IMPL, "len", len()),
        Binding::method(LIST_IMPL, "is_empty", is_empty()),
        Binding::method(LIST_IMPL, "get", get()),
        Binding::method(MUTABLE_LIST_IMPL, "push", push::<false>()),
        Binding::method(MUTABLE_LIST_IMPL, "pop", pop()),
        Binding::method(MUTABLE_LIST_IMPL, "insert", insert::<false>()),
        Binding::method(MUTABLE_LIST_IMPL, "remove", remove()),
        Binding::method(MUTABLE_LIST_IMPL, "clear", clear()),
        Binding::method(MUTABLE_LIST_IMPL, "set", set()),
    ]);
    sort::register(m);
}

const ITEMS: usize = 0;

/// The same rooted view serves methods, guarded callbacks and JSON traversal.
pub(crate) struct VecRef<'a> {
    owner: BoundStorage<'a, ()>,
}

impl<'a> VecRef<'a> {
    fn argument(cx: &mut GenericCtx<'a, '_>, index: usize) -> Result<Self, NativeFault> {
        let value = cx.arg(index)?;
        Self::new(cx, value)
    }

    pub(crate) fn new(
        cx: &GenericCtx<'a, '_>,
        owner: GenericValue<'_>,
    ) -> Result<Self, NativeFault> {
        Ok(Self {
            owner: cx.bind_storage(&owner, 1)?,
        })
    }

    pub(crate) fn len(&self, cx: &mut GenericCtx<'_, '_>) -> Result<usize, NativeFault> {
        cx.len(&self.owner, ITEMS)
    }

    fn revision(&self, cx: &mut GenericCtx<'_, '_>) -> Result<u64, NativeFault> {
        cx.revision(&self.owner)
    }

    fn pair<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        first: usize,
        second: usize,
    ) -> Result<[GenericValue<'s>; 2], NativeFault> {
        cx.read_pair(&self.owner, [(ITEMS, first), (ITEMS, second)])
    }

    pub(crate) fn at<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        index: usize,
    ) -> Result<GenericValue<'s>, NativeFault> {
        cx.get(&self.owner, ITEMS, index)
    }

    fn get<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        index: u64,
    ) -> Result<Option<GenericValue<'s>>, NativeFault> {
        match usize::try_from(index) {
            Ok(index) => cx.lookup(&self.owner, ITEMS, index),
            Err(_) => Ok(None),
        }
    }

    fn get_at_revision<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        index: u64,
        revision: u64,
    ) -> Result<Option<GenericValue<'s>>, NativeFault> {
        if revision != self.revision(cx)? {
            return Err(NativeFault::Failed(
                "Vec iterator invalidated by structural mutation",
            ));
        }
        self.get(cx, index)
    }

    fn grow(&self, cx: &mut GenericCtx<'_, '_>, capacity: usize) -> Result<(), NativeFault> {
        let required = capacity.checked_add(1).ok_or(CAPACITY)?;
        let doubled = capacity.checked_mul(2).unwrap_or(required);
        cx.resize(&self.owner, &[(ITEMS, required.max(doubled))])
    }

    pub(crate) fn push(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        if let Some(capacity) = cx.push_or_full(&self.owner, ITEMS, value)? {
            self.grow(cx, capacity)?;
            cx.push_row(&self.owner, [(ITEMS, value)])?;
        }
        Ok(())
    }
}

fn new() -> GenericAdapter {
    GenericAdapter::plain(&[], GenericResult::Value(VEC), |cx| {
        cx.alloc(()).map(GenericOutput::Value)
    })
}

fn from_array() -> GenericAdapter {
    GenericAdapter::plain(&[GenericParam::Array(0)], GenericResult::Value(VEC), |cx| {
        let source = cx.arg(0)?;
        let len = cx.array_len(&source)?;
        let owner = cx.alloc(())?;
        let values = VecRef::new(cx, owner)?;
        if len != 0 {
            cx.resize(&values.owner, &[(ITEMS, len)])?;
        }
        for index in 0..len {
            if index.is_multiple_of(256) {
                cx.check_cancel()?;
            }
            cx.with_temp_scope(|row| {
                let value = row.array_get(&source, index)?;
                row.push_row(&values.owner, [(ITEMS, &value)])
            })?;
        }
        Ok(GenericOutput::Value(owner))
    })
}

fn len() -> GenericAdapter {
    GenericAdapter::plain(&[VEC], GenericResult::Value(U64), |cx| {
        let values = VecRef::argument(cx, 0)?;
        let len = values.len(cx)?;
        cx.scalar(len as u64).map(GenericOutput::Value)
    })
}

fn is_empty() -> GenericAdapter {
    GenericAdapter::plain(&[VEC], BOOL, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let len = values.len(cx)?;
        cx.scalar(len == 0).map(GenericOutput::Value)
    })
}

fn get() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64], OPTIONAL_ITEM, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let index = cx.scalar_arg(1)?;
        values.get(cx, index).map(GenericOutput::Option)
    })
}

fn index() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64], GenericResult::Value(ITEM), |cx| {
        let values = VecRef::argument(cx, 0)?;
        let index = cx.scalar_arg(1)?;
        values
            .get(cx, index)?
            .map(GenericOutput::Value)
            .ok_or(BOUNDS)
    })
}

fn push<const FLUENT: bool>() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, ITEM], mutation_result(VEC, FLUENT), |cx| {
        let values = VecRef::argument(cx, 0)?;
        let value = cx.arg(1)?;
        values.push(cx, &value)?;
        fluent::<FLUENT>(cx, values.owner.value())
    })
}

fn fluent<'a, const FLUENT: bool>(
    cx: &mut GenericCtx<'a, '_>,
    owner: GenericValue<'a>,
) -> Result<GenericOutput<'a>, NativeFault> {
    if FLUENT {
        Ok(GenericOutput::Value(owner))
    } else {
        cx.scalar(()).map(GenericOutput::Value)
    }
}

fn pop() -> GenericAdapter {
    GenericAdapter::plain(&[VEC], OPTIONAL_ITEM, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let len = values.len(cx)?;
        cx.remove(&values.owner, ITEMS, len.saturating_sub(1))
            .map(GenericOutput::Option)
    })
}

fn set() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64, ITEM], UNIT, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let index = usize::try_from(cx.scalar_arg::<u64>(1)?).map_err(|_| BOUNDS)?;
        let value = cx.arg(2)?;
        if !cx.replace(&values.owner, ITEMS, index, &value)? {
            return Err(BOUNDS);
        }
        cx.scalar(()).map(GenericOutput::Value)
    })
}

fn swap() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64, U64], UNIT, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let a = usize::try_from(cx.scalar_arg::<u64>(1)?).map_err(|_| BOUNDS)?;
        let b = usize::try_from(cx.scalar_arg::<u64>(2)?).map_err(|_| BOUNDS)?;
        let len = values.len(cx)?;
        if a >= len || b >= len {
            return Err(BOUNDS);
        }
        let output = cx.scalar(())?;
        cx.swap_structural(&values.owner, ITEMS, a, b)?;
        Ok(GenericOutput::Value(output))
    })
}

fn insert<const FLUENT: bool>() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64, ITEM], mutation_result(VEC, FLUENT), |cx| {
        let values = VecRef::argument(cx, 0)?;
        let index: u64 = cx.scalar_arg(1)?;
        let value = cx.arg(2)?;
        let len = values.len(cx)?;
        if index > len as u64 {
            return Err(BOUNDS);
        }
        if cx.capacity(&values.owner, ITEMS)? == len {
            values.grow(cx, len)?;
        }
        cx.insert(&values.owner, ITEMS, index as usize, &value)?;
        fluent::<FLUENT>(cx, values.owner.value())
    })
}

fn remove() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64], OPTIONAL_ITEM, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let Ok(index) = usize::try_from(cx.scalar_arg::<u64>(1)?) else {
            return Ok(GenericOutput::Option(None));
        };
        cx.remove(&values.owner, ITEMS, index)
            .map(GenericOutput::Option)
    })
}

fn clear() -> GenericAdapter {
    GenericAdapter::plain(&[VEC], UNIT, |cx| {
        let values = VecRef::argument(cx, 0)?;
        cx.clear_rows(&values.owner)?;
        cx.scalar(()).map(GenericOutput::Value)
    })
}

fn reserve() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64], UNIT, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let additional = usize::try_from(cx.scalar_arg::<u64>(1)?).map_err(|_| CAPACITY)?;
        let len = values.len(cx)?;
        let required = len.checked_add(additional).ok_or(CAPACITY)?;
        if required > cx.capacity(&values.owner, ITEMS)? {
            cx.resize(&values.owner, &[(ITEMS, required)])?;
        }
        cx.scalar(()).map(GenericOutput::Value)
    })
}

fn revision() -> GenericAdapter {
    GenericAdapter::plain(&[VEC], GenericResult::Value(U64), |cx| {
        let values = VecRef::argument(cx, 0)?;
        let revision = values.revision(cx)?;
        cx.scalar(revision).map(GenericOutput::Value)
    })
}

fn at_revision() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, U64, U64], OPTIONAL_ITEM, |cx| {
        let values = VecRef::argument(cx, 0)?;
        let index = cx.scalar_arg(1)?;
        let revision = cx.scalar_arg(2)?;
        values
            .get_at_revision(cx, index, revision)
            .map(GenericOutput::Option)
    })
}
