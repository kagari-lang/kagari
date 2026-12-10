//! Native operations over the Runtime-owned `VecDeque<T>` ring.

mod traits;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericLane, GenericNativeFn, GenericOutput, GenericParam, GenericResult,
        GenericValue, LaneId, NativeFault, NativeTarget,
    },
    native::bundled::{Binding, StorageBinding},
};
use kagari_types::scalar::BuiltinType;

use super::{UNIT, function, method};

const DEQUE_IMPL: &str = "impl<T> VecDeque<T>";
const TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "VecDeque");
const DEQUE: GenericParam = GenericParam::Managed {
    target: TARGET,
    arguments: &[0],
};
const ITEM: GenericParam = GenericParam::TypeParam(0);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const OPTIONAL_ITEM: GenericResult = GenericResult::Option(ITEM);

pub(super) fn storage() -> StorageBinding {
    StorageBinding::generic::<()>(TARGET, &[GenericLane::RingTypeParam(0)])
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        traits::debug_binding(),
        traits::equality_binding(),
        function::<Revision>("deque_revision"),
        function::<AtRevision>("deque_at_revision"),
        method::<New>(DEQUE_IMPL, "new"),
        method::<WithCapacity>(DEQUE_IMPL, "with_capacity"),
        method::<Len>(DEQUE_IMPL, "len"),
        method::<Get>(DEQUE_IMPL, "get"),
        method::<Push<true>>(DEQUE_IMPL, "push_front"),
        method::<Push<false>>(DEQUE_IMPL, "push_back"),
        method::<Pop<true>>(DEQUE_IMPL, "pop_front"),
        method::<Pop<false>>(DEQUE_IMPL, "pop_back"),
        method::<Clear>(DEQUE_IMPL, "clear"),
    ]);
}

fn scalar_arg(cx: &mut GenericCtx<'_, '_>, index: usize) -> Result<u64, NativeFault> {
    let arg = cx.arg(index)?;
    cx.read_scalar(&arg)
}

fn owner<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<(GenericValue<'a>, LaneId<'a>), NativeFault> {
    let owner = cx.arg(0)?;
    let lane = cx.ring_lane(&owner, 0)?;
    Ok((owner, lane))
}

fn get<'a>(
    cx: &mut GenericCtx<'a, '_>,
    owner: &GenericValue<'_>,
    lane: LaneId<'_>,
    index: u64,
) -> Result<Option<GenericValue<'a>>, NativeFault> {
    let len = cx.ring_len::<()>(owner, lane)?;
    match usize::try_from(index) {
        Ok(index) if index < len => cx.ring_get::<()>(owner, lane, index).map(Some),
        _ => Ok(None),
    }
}

fn get_at_revision<'a>(
    cx: &mut GenericCtx<'a, '_>,
    owner: &GenericValue<'_>,
    lane: LaneId<'_>,
    index: u64,
    revision: u64,
) -> Result<Option<GenericValue<'a>>, NativeFault> {
    if revision != cx.ring_revision::<()>(owner, lane)? {
        return Err(NativeFault::Failed(
            "VecDeque iterator invalidated by structural mutation",
        ));
    }
    get(cx, owner, lane, index)
}

struct New;

impl GenericNativeFn for New {
    const PARAMETERS: &'static [GenericParam] = &[];
    const RESULT: GenericResult = GenericResult::Value(DEQUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        cx.alloc(()).map(GenericOutput::Value)
    }
}

struct WithCapacity;

impl GenericNativeFn for WithCapacity {
    const PARAMETERS: &'static [GenericParam] = &[U64];
    const RESULT: GenericResult = GenericResult::Value(DEQUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let capacity = usize::try_from(scalar_arg(cx, 0)?)
            .map_err(|_| NativeFault::Failed("VecDeque capacity does not fit the machine"))?;
        let owner = cx.alloc(())?;
        let lane = cx.ring_lane(&owner, 0)?;
        cx.ring_reserve::<()>(&owner, lane, capacity)?;
        Ok(GenericOutput::Value(owner))
    }
}

struct Len;

impl GenericNativeFn for Len {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let len = cx.ring_len::<()>(&owner, lane)?;
        cx.scalar(len as u64).map(GenericOutput::Value)
    }
}

struct Get;

impl GenericNativeFn for Get {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE, U64];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        get(cx, &owner, lane, index).map(GenericOutput::Option)
    }
}

struct Push<const FRONT: bool>;

impl<const FRONT: bool> GenericNativeFn for Push<FRONT> {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE, ITEM];
    const RESULT: GenericResult = GenericResult::Value(DEQUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let value = cx.arg(1)?;
        cx.ring_push::<()>(&owner, lane, &value, FRONT)?;
        Ok(GenericOutput::Value(owner))
    }
}

struct Pop<const FRONT: bool>;

impl<const FRONT: bool> GenericNativeFn for Pop<FRONT> {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        cx.ring_pop::<()>(&owner, lane, FRONT)
            .map(GenericOutput::Option)
    }
}

struct Clear;

impl GenericNativeFn for Clear {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        cx.ring_clear::<()>(&owner, lane)?;
        cx.scalar(()).map(GenericOutput::Value)
    }
}

struct Revision;

impl GenericNativeFn for Revision {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let revision = cx.ring_revision::<()>(&owner, lane)?;
        cx.scalar(revision).map(GenericOutput::Value)
    }
}

struct AtRevision;

impl GenericNativeFn for AtRevision {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE, U64, U64];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        let revision = scalar_arg(cx, 2)?;
        get_at_revision(cx, &owner, lane, index, revision).map(GenericOutput::Option)
    }
}
