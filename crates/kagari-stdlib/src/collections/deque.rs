//! Native operations over the Runtime-owned `VecDeque<T>` ring.

mod traits;

use kagari_runtime::{
    compact::{
        BoundStorage, GenericAdapter, GenericCtx, GenericLane, GenericOutput, GenericParam,
        GenericResult, GenericValue, NativeFault, NativeTarget,
    },
    native::bundled::{Binding, NativeModule, StorageBinding},
};
use kagari_types::scalar::BuiltinType;

use super::UNIT;

const DEQUE_IMPL: &str = "impl<T> VecDeque<T>";
const TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "VecDeque");
const DEQUE: GenericParam = GenericParam::Managed {
    target: TARGET,
    arguments: &[0],
};
const ITEM: GenericParam = GenericParam::TypeParam(0);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const OPTIONAL_ITEM: GenericResult = GenericResult::Option(ITEM);

pub(super) fn register(m: &mut NativeModule) {
    m.storage(StorageBinding::generic::<()>(
        TARGET,
        &[GenericLane::RingTypeParam(0)],
    ));
    m.extend([
        traits::debug_binding(),
        traits::equality_binding(),
        Binding::function("deque_revision", revision()),
        Binding::function("deque_at_revision", at_revision()),
        Binding::method(DEQUE_IMPL, "new", new()),
        Binding::method(DEQUE_IMPL, "with_capacity", with_capacity()),
        Binding::method(DEQUE_IMPL, "len", len()),
        Binding::method(DEQUE_IMPL, "get", get()),
        Binding::method(DEQUE_IMPL, "push_front", push::<true>()),
        Binding::method(DEQUE_IMPL, "push_back", push::<false>()),
        Binding::method(DEQUE_IMPL, "pop_front", pop::<true>()),
        Binding::method(DEQUE_IMPL, "pop_back", pop::<false>()),
        Binding::method(DEQUE_IMPL, "clear", clear()),
    ]);
}

const ITEMS: usize = 0;

struct DequeRef<'a> {
    owner: BoundStorage<'a, ()>,
}

impl<'a> DequeRef<'a> {
    fn argument(cx: &mut GenericCtx<'a, '_>, index: usize) -> Result<Self, NativeFault> {
        let value = cx.arg(index)?;
        Ok(Self {
            owner: cx.bind_storage(&value, 1)?,
        })
    }

    fn len(&self, cx: &mut GenericCtx<'_, '_>) -> Result<usize, NativeFault> {
        cx.ring_len(&self.owner, ITEMS)
    }

    fn revision(&self, cx: &mut GenericCtx<'_, '_>) -> Result<u64, NativeFault> {
        cx.ring_revision(&self.owner, ITEMS)
    }

    fn get<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        index: u64,
    ) -> Result<Option<GenericValue<'s>>, NativeFault> {
        match usize::try_from(index) {
            Ok(index) => cx.ring_lookup(&self.owner, ITEMS, index),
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
                "VecDeque iterator invalidated by structural mutation",
            ));
        }
        self.get(cx, index)
    }
}

fn new() -> GenericAdapter {
    GenericAdapter::plain(&[], GenericResult::Value(DEQUE), |cx| {
        cx.alloc(()).map(GenericOutput::Value)
    })
}

fn with_capacity() -> GenericAdapter {
    GenericAdapter::plain(&[U64], GenericResult::Value(DEQUE), |cx| {
        let capacity = usize::try_from(cx.scalar_arg::<u64>(0)?)
            .map_err(|_| NativeFault::Failed("VecDeque capacity does not fit the machine"))?;
        let owner = cx.alloc(())?;
        let storage = cx.bind_storage::<()>(&owner, 1)?;
        cx.ring_reserve(&storage, ITEMS, capacity)?;
        Ok(GenericOutput::Value(owner))
    })
}

fn len() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE], GenericResult::Value(U64), |cx| {
        let values = DequeRef::argument(cx, 0)?;
        let len = values.len(cx)?;
        cx.scalar(len as u64).map(GenericOutput::Value)
    })
}

fn get() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE, U64], OPTIONAL_ITEM, |cx| {
        let values = DequeRef::argument(cx, 0)?;
        let index = cx.scalar_arg::<u64>(1)?;
        values.get(cx, index).map(GenericOutput::Option)
    })
}

fn push<const FRONT: bool>() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE, ITEM], GenericResult::Value(DEQUE), |cx| {
        let values = DequeRef::argument(cx, 0)?;
        let value = cx.arg(1)?;
        cx.ring_push(&values.owner, ITEMS, &value, FRONT)?;
        Ok(GenericOutput::Value(values.owner.value()))
    })
}

fn pop<const FRONT: bool>() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE], OPTIONAL_ITEM, |cx| {
        let values = DequeRef::argument(cx, 0)?;
        cx.ring_pop(&values.owner, ITEMS, FRONT)
            .map(GenericOutput::Option)
    })
}

fn clear() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE], UNIT, |cx| {
        let values = DequeRef::argument(cx, 0)?;
        cx.ring_clear(&values.owner, ITEMS)?;
        cx.scalar(()).map(GenericOutput::Value)
    })
}

fn revision() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE], GenericResult::Value(U64), |cx| {
        let values = DequeRef::argument(cx, 0)?;
        let revision = values.revision(cx)?;
        cx.scalar(revision).map(GenericOutput::Value)
    })
}

fn at_revision() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE, U64, U64], OPTIONAL_ITEM, |cx| {
        let values = DequeRef::argument(cx, 0)?;
        let index = cx.scalar_arg::<u64>(1)?;
        let revision = cx.scalar_arg::<u64>(2)?;
        values
            .get_at_revision(cx, index, revision)
            .map(GenericOutput::Option)
    })
}
