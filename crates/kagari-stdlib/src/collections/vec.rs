//! Native lane operations for the authored `Vec<T>`.

mod debug;
mod equality;
mod sort;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericLane, GenericNativeFn, GenericOutput, GenericParam, GenericResult,
        GenericValue, LaneId, NativeFault, NativeTarget, Scalar,
    },
    native::bundled::{NativeModule, StorageBinding},
};
use kagari_types::scalar::BuiltinType;

use super::{UNIT, function, method, mutation_result};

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
        function::<Revision>("vec_revision"),
        function::<AtRevision>("vec_at_revision"),
        method::<New>(VEC_IMPL, "new"),
        method::<FromArray>(VEC_IMPL, "from"),
        method::<Len>(VEC_IMPL, "len"),
        method::<IsEmpty>(VEC_IMPL, "is_empty"),
        method::<Get>(VEC_IMPL, "get"),
        method::<Push<true>>(VEC_IMPL, "push"),
        method::<Pop>(VEC_IMPL, "pop"),
        method::<Set>(VEC_IMPL, "set"),
        method::<Swap>(VEC_IMPL, "swap"),
        method::<Insert<true>>(VEC_IMPL, "insert"),
        method::<Remove>(VEC_IMPL, "remove"),
        method::<Clear>(VEC_IMPL, "clear"),
        method::<Reserve>(VEC_IMPL, "reserve"),
        method::<Index>("impl<T> Index<u64> for Vec<T>", "index"),
        method::<Len>(LIST_IMPL, "len"),
        method::<IsEmpty>(LIST_IMPL, "is_empty"),
        method::<Get>(LIST_IMPL, "get"),
        method::<Push<false>>(MUTABLE_LIST_IMPL, "push"),
        method::<Pop>(MUTABLE_LIST_IMPL, "pop"),
        method::<Insert<false>>(MUTABLE_LIST_IMPL, "insert"),
        method::<Remove>(MUTABLE_LIST_IMPL, "remove"),
        method::<Clear>(MUTABLE_LIST_IMPL, "clear"),
        method::<Set>(MUTABLE_LIST_IMPL, "set"),
    ]);
    sort::register(m);
}

fn scalar_arg<T: Scalar>(cx: &mut GenericCtx<'_, '_>, index: usize) -> Result<T, NativeFault> {
    let arg = cx.arg(index)?;
    cx.read_scalar(&arg)
}

fn owner<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<(GenericValue<'a>, LaneId<'a>), NativeFault> {
    let owner = cx.arg(0)?;
    let lane = cx.lane(&owner, 0)?;
    Ok((owner, lane))
}

fn read_index(index: u64, len: usize) -> Option<usize> {
    if index < len as u64 {
        Some(index as usize)
    } else {
        None
    }
}

fn get<'a>(
    cx: &mut GenericCtx<'a, '_>,
    owner: &GenericValue<'_>,
    lane: LaneId<'_>,
    index: u64,
) -> Result<Option<GenericValue<'a>>, NativeFault> {
    let len = cx.len::<()>(owner, lane)?;
    read_index(index, len)
        .map(|index| cx.get::<()>(owner, lane, index))
        .transpose()
}

fn reserve_one(
    cx: &mut GenericCtx<'_, '_>,
    owner: &GenericValue<'_>,
    lane: LaneId<'_>,
    len: usize,
) -> Result<(), NativeFault> {
    let capacity = cx.capacity::<()>(owner, lane)?;
    if capacity == len {
        let required = len.checked_add(1).ok_or(CAPACITY)?;
        let doubled = capacity.checked_mul(2).unwrap_or(required);
        cx.resize::<()>(owner, &[(lane, required.max(doubled))])?;
    }
    Ok(())
}

struct New;

impl GenericNativeFn for New {
    const PARAMETERS: &'static [GenericParam] = &[];
    const RESULT: GenericResult = GenericResult::Value(VEC);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        cx.alloc(()).map(GenericOutput::Value)
    }
}

struct FromArray;

impl GenericNativeFn for FromArray {
    const PARAMETERS: &'static [GenericParam] = &[GenericParam::Array(0)];
    const RESULT: GenericResult = GenericResult::Value(VEC);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let source = cx.arg(0)?;
        let len = cx.array_len(&source)?;
        let owner = cx.alloc(())?;
        let lane = cx.lane(&owner, 0)?;
        if len != 0 {
            cx.resize::<()>(&owner, &[(lane, len)])?;
        }
        for index in 0..len {
            if index.is_multiple_of(256) {
                cx.check_cancel()?;
            }
            cx.with_temp_scope(|row| {
                let value = row.array_get(&source, index)?;
                row.push_row::<(), 1>(&owner, [(lane, &value)])
            })?;
        }
        Ok(GenericOutput::Value(owner))
    }
}

struct Len;

impl GenericNativeFn for Len {
    const PARAMETERS: &'static [GenericParam] = &[VEC];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let len = cx.len::<()>(&owner, lane)?;
        cx.scalar(len as u64).map(GenericOutput::Value)
    }
}

struct IsEmpty;

impl GenericNativeFn for IsEmpty {
    const PARAMETERS: &'static [GenericParam] = &[VEC];
    const RESULT: GenericResult = BOOL;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let len = cx.len::<()>(&owner, lane)?;
        cx.scalar(len == 0).map(GenericOutput::Value)
    }
}

struct Get;

impl GenericNativeFn for Get {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        get(cx, &owner, lane, index).map(GenericOutput::Option)
    }
}

struct Index;

impl GenericNativeFn for Index {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64];
    const RESULT: GenericResult = GenericResult::Value(ITEM);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        get(cx, &owner, lane, index)?
            .map(GenericOutput::Value)
            .ok_or(BOUNDS)
    }
}

/// A rooted vector and its element lane, with no outstanding payload loan.
pub(crate) struct VecRef<'a> {
    owner: GenericValue<'a>,
    lane: LaneId<'a>,
}

impl<'a> VecRef<'a> {
    pub(crate) fn new(
        cx: &GenericCtx<'a, '_>,
        owner: GenericValue<'a>,
    ) -> Result<Self, NativeFault> {
        let lane = cx.lane(&owner, 0)?;
        Ok(Self { owner, lane })
    }

    pub(crate) fn len(&self, cx: &mut GenericCtx<'_, '_>) -> Result<usize, NativeFault> {
        cx.len::<()>(&self.owner, self.lane)
    }

    pub(crate) fn at<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        index: usize,
    ) -> Result<GenericValue<'s>, NativeFault> {
        cx.get::<()>(&self.owner, self.lane, index)
    }

    pub(crate) fn push(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let len = self.len(cx)?;
        reserve_one(cx, &self.owner, self.lane, len)?;
        cx.push_row::<(), 1>(&self.owner, [(self.lane, value)])
    }
}

struct Push<const FLUENT: bool>;

impl<const FLUENT: bool> GenericNativeFn for Push<FLUENT> {
    const PARAMETERS: &'static [GenericParam] = &[VEC, ITEM];
    const RESULT: GenericResult = mutation_result(VEC, FLUENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let owner = cx.arg(0)?;
        let values = VecRef::new(cx, owner)?;
        let value = cx.arg(1)?;
        values.push(cx, &value)?;
        fluent::<FLUENT>(cx, values.owner)
    }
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

struct Pop;

impl GenericNativeFn for Pop {
    const PARAMETERS: &'static [GenericParam] = &[VEC];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let len = cx.len::<()>(&owner, lane)?;
        cx.remove::<()>(&owner, lane, len.saturating_sub(1))
            .map(GenericOutput::Option)
    }
}

struct Set;

impl GenericNativeFn for Set {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64, ITEM];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        let value = cx.arg(2)?;
        let len = cx.len::<()>(&owner, lane)?;
        let index = read_index(index, len).ok_or(BOUNDS)?;
        cx.set::<()>(&owner, lane, index, &value)?;
        cx.scalar(()).map(GenericOutput::Value)
    }
}

struct Swap;

impl GenericNativeFn for Swap {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64, U64];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let a = usize::try_from(scalar_arg::<u64>(cx, 1)?).map_err(|_| BOUNDS)?;
        let b = usize::try_from(scalar_arg::<u64>(cx, 2)?).map_err(|_| BOUNDS)?;
        let len = cx.len::<()>(&owner, lane)?;
        if a >= len || b >= len {
            return Err(BOUNDS);
        }
        let output = cx.scalar(())?;
        cx.swap_structural::<()>(&owner, lane, a, b)?;
        Ok(GenericOutput::Value(output))
    }
}

struct Insert<const FLUENT: bool>;

impl<const FLUENT: bool> GenericNativeFn for Insert<FLUENT> {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64, ITEM];
    const RESULT: GenericResult = mutation_result(VEC, FLUENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index: u64 = scalar_arg(cx, 1)?;
        let value = cx.arg(2)?;
        let len = cx.len::<()>(&owner, lane)?;
        if index > len as u64 {
            return Err(BOUNDS);
        }
        reserve_one(cx, &owner, lane, len)?;
        cx.insert::<()>(&owner, lane, index as usize, &value)?;
        fluent::<FLUENT>(cx, owner)
    }
}

struct Remove;

impl GenericNativeFn for Remove {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        let len = cx.len::<()>(&owner, lane)?;
        let Some(index) = read_index(index, len) else {
            return Ok(GenericOutput::Option(None));
        };
        cx.remove::<()>(&owner, lane, index)
            .map(GenericOutput::Option)
    }
}

struct Clear;

impl GenericNativeFn for Clear {
    const PARAMETERS: &'static [GenericParam] = &[VEC];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        cx.mark_structural::<()>(&owner)?;
        cx.clear::<()>(&owner, lane)?;
        cx.scalar(()).map(GenericOutput::Value)
    }
}

struct Reserve;

impl GenericNativeFn for Reserve {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let additional = usize::try_from(scalar_arg::<u64>(cx, 1)?).map_err(|_| CAPACITY)?;
        let len = cx.len::<()>(&owner, lane)?;
        let required = len.checked_add(additional).ok_or(CAPACITY)?;
        if required > cx.capacity::<()>(&owner, lane)? {
            cx.resize::<()>(&owner, &[(lane, required)])?;
        }
        cx.scalar(()).map(GenericOutput::Value)
    }
}

struct Revision;

impl GenericNativeFn for Revision {
    const PARAMETERS: &'static [GenericParam] = &[VEC];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let owner = cx.arg(0)?;
        let revision = cx.revision::<()>(&owner)?;
        cx.scalar(revision).map(GenericOutput::Value)
    }
}

struct AtRevision;

impl GenericNativeFn for AtRevision {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64, U64];
    const RESULT: GenericResult = OPTIONAL_ITEM;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let index = scalar_arg(cx, 1)?;
        let revision = scalar_arg(cx, 2)?;
        get_at_revision(cx, &owner, lane, index, revision).map(GenericOutput::Option)
    }
}

fn get_at_revision<'a>(
    cx: &mut GenericCtx<'a, '_>,
    owner: &GenericValue<'_>,
    lane: LaneId<'_>,
    index: u64,
    revision: u64,
) -> Result<Option<GenericValue<'a>>, NativeFault> {
    if revision != cx.revision::<()>(owner)? {
        return Err(NativeFault::Failed(
            "Vec iterator invalidated by structural mutation",
        ));
    }
    get(cx, owner, lane, index)
}
