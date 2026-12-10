//! Native lane operations for the authored `Vec<T>`.

mod sort;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericLane, GenericNativeFn, GenericOutput, GenericParam, GenericResult,
        GenericValue, LaneId, NativeFault, NativeTarget, Scalar,
    },
    native::bundled::{Binding, CompactBinding, StorageBinding},
};
use kagari_types::scalar::BuiltinType;

const VEC_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "Vec");
const VEC: GenericParam = GenericParam::Managed {
    target: VEC_TARGET,
    arguments: &[0],
};
const ITEM: GenericParam = GenericParam::TypeParam(0);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const UNIT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));
const OPTIONAL_ITEM: GenericResult = GenericResult::Option(ITEM);
const BOUNDS: NativeFault = NativeFault::Failed("Vec index out of bounds");
const CAPACITY: NativeFault = NativeFault::Failed("Vec capacity does not fit the machine");

pub(super) fn storage() -> StorageBinding {
    StorageBinding::generic::<()>(VEC_TARGET, &[GenericLane::TypeParam(0)])
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        binding::<New>("vec_new"),
        binding::<Len>("vec_len"),
        binding::<Get>("vec_get"),
        binding::<Index>("vec_index"),
        binding::<Push>("vec_push"),
        binding::<Pop>("vec_pop"),
        binding::<Set>("vec_set"),
        binding::<Insert>("vec_insert"),
        binding::<Remove>("vec_remove"),
        binding::<Clear>("vec_clear"),
        binding::<Reserve>("vec_reserve"),
        binding::<Revision>("vec_revision"),
        binding::<AtRevision>("vec_at_revision"),
    ]);
    sort::source_bindings(bindings);
}

fn binding<N: GenericNativeFn>(name: &'static str) -> Binding {
    Binding::function(name, CompactBinding::generic::<N>())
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

struct Push;

impl GenericNativeFn for Push {
    const PARAMETERS: &'static [GenericParam] = &[VEC, ITEM];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let value = cx.arg(1)?;
        let len = cx.len::<()>(&owner, lane)?;
        reserve_one(cx, &owner, lane, len)?;
        cx.push_row::<(), 1>(&owner, [(lane, &value)])?;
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

struct Insert;

impl GenericNativeFn for Insert {
    const PARAMETERS: &'static [GenericParam] = &[VEC, U64, ITEM];
    const RESULT: GenericResult = UNIT;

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
        cx.scalar(()).map(GenericOutput::Value)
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
        let revision: u64 = scalar_arg(cx, 2)?;
        if revision != cx.revision::<()>(&owner)? {
            return Err(NativeFault::Failed(
                "Vec iterator invalidated by structural mutation",
            ));
        }
        get(cx, &owner, lane, index).map(GenericOutput::Option)
    }
}
