//! Native bindings for the authored `HashMap<K, V>` and `HashSet<T>`.

mod index;
mod table;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericLane, GenericNativeFn, GenericOutput, GenericParam, GenericResult,
        NativeFault, NativeTarget,
    },
    error::RuntimeError,
    native::bundled::{
        Binding, CompactBinding, StorageBinding, hash_requirement, partial_eq_requirements,
    },
};
use kagari_types::scalar::BuiltinType;

use self::table::Table;

const MAP: bool = true;
const SET: bool = false;
const MAP_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "HashMap");
const SET_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "HashSet");
const KEY: GenericParam = GenericParam::TypeParam(0);
const VALUE: GenericParam = GenericParam::TypeParam(1);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const UNIT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));
const BOOL: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool));
const U32_LANE: GenericLane = GenericLane::Scalar(BuiltinType::U32);
const HASH_LANE: GenericLane = GenericLane::Scalar(BuiltinType::I64);
const KEY_LANE: GenericLane = GenericLane::TypeParam(0);
const VALUE_LANE: GenericLane = GenericLane::TypeParam(1);

pub(super) fn storage() -> [StorageBinding; 2] {
    [
        StorageBinding::generic::<()>(
            MAP_TARGET,
            &[
                U32_LANE, U32_LANE, U32_LANE, HASH_LANE, KEY_LANE, VALUE_LANE,
            ],
        ),
        StorageBinding::generic::<()>(
            SET_TARGET,
            &[U32_LANE, U32_LANE, U32_LANE, HASH_LANE, KEY_LANE],
        ),
    ]
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        binding::<New<MAP>>("map_new"),
        binding::<Len<MAP>>("map_len"),
        probe_binding::<Get>("map_get"),
        probe_binding::<Contains<MAP>>("map_contains"),
        probe_binding::<Insert<MAP>>("map_insert"),
        probe_binding::<Remove<MAP>>("map_remove"),
        binding::<Clear<MAP>>("map_clear"),
        binding::<Revision<MAP>>("map_revision"),
        binding::<KeyAt<MAP>>("map_key_at"),
        binding::<ValueAt>("map_value_at"),
        binding::<New<SET>>("set_new"),
        binding::<Len<SET>>("set_len"),
        probe_binding::<Contains<SET>>("set_contains"),
        probe_binding::<Insert<SET>>("set_insert"),
        probe_binding::<Remove<SET>>("set_remove"),
        binding::<Clear<SET>>("set_clear"),
        binding::<Revision<SET>>("set_revision"),
        binding::<KeyAt<SET>>("set_at"),
    ]);
}

fn binding<N: GenericNativeFn>(name: &'static str) -> Binding {
    Binding::function(name, CompactBinding::generic::<N>())
}

fn probe_binding<N: GenericNativeFn>(name: &'static str) -> Binding {
    binding::<N>(name).with_requirements(|signature, catalog| {
        let key = signature
            .generic_params
            .first()
            .ok_or_else(|| RuntimeError::metadata_conflict("hash table key parameter"))?
            .as_type();
        let mut requirements = vec![hash_requirement(catalog, key.clone())?];
        requirements.extend(partial_eq_requirements(catalog, vec![key])?);
        Ok(requirements)
    })
}

const fn owner_param(map: bool) -> GenericParam {
    if map {
        GenericParam::Managed {
            target: MAP_TARGET,
            arguments: &[0, 1],
        }
    } else {
        GenericParam::Managed {
            target: SET_TARGET,
            arguments: &[0],
        }
    }
}

struct New<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for New<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[];
    const RESULT: GenericResult = GenericResult::Value(owner_param(MAP));

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        cx.alloc(()).map(GenericOutput::Value)
    }
}

struct Len<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Len<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP)];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let len = Table::new(cx, MAP)?.len(cx)?;
        cx.scalar(len as u64).map(GenericOutput::Value)
    }
}

struct Get;

impl GenericNativeFn for Get {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), KEY];
    const RESULT: GenericResult = GenericResult::Option(VALUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        let (_, row) = table.probe(cx)?;
        let value = row.map(|row| table.value(cx, row)).transpose()?;
        Ok(GenericOutput::Option(value))
    }
}

struct Contains<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Contains<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), KEY];
    const RESULT: GenericResult = BOOL;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        let (_, row) = table.probe(cx)?;
        cx.scalar(row.is_some()).map(GenericOutput::Value)
    }
}

struct Insert<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Insert<MAP> {
    const PARAMETERS: &'static [GenericParam] = if MAP {
        &[owner_param(MAP), KEY, VALUE]
    } else {
        &[owner_param(SET), KEY]
    };
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        table.check_edit(cx)?;
        let (hash, row) = table.probe(cx)?;
        let value = if MAP { Some(cx.arg(2)?) } else { None };
        let out = cx.scalar(())?;
        match row {
            Some(row) => table.overwrite(cx, row, value.as_ref())?,
            None => {
                let key = cx.arg(1)?;
                table.append(cx, hash, &key, value.as_ref())?;
            }
        }
        Ok(GenericOutput::Value(out))
    }
}

struct Remove<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Remove<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), KEY];
    const RESULT: GenericResult = if MAP {
        GenericResult::Option(VALUE)
    } else {
        BOOL
    };

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        table.check_edit(cx)?;
        let (hash, row) = table.probe(cx)?;
        let out = if MAP {
            GenericOutput::Option(row.map(|row| table.value(cx, row)).transpose()?)
        } else {
            GenericOutput::Value(cx.scalar(row.is_some())?)
        };
        if let Some(row) = row {
            table.remove(cx, hash, row)?;
        }
        Ok(out)
    }
}

struct Clear<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Clear<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP)];
    const RESULT: GenericResult = UNIT;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        table.check_edit(cx)?;
        let out = cx.scalar(())?;
        table.clear(cx)?;
        Ok(GenericOutput::Value(out))
    }
}

struct Revision<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Revision<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP)];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let revision = Table::new(cx, MAP)?.revision(cx)?;
        cx.scalar(revision).map(GenericOutput::Value)
    }
}

struct KeyAt<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for KeyAt<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), U64, U64];
    const RESULT: GenericResult = GenericResult::Option(KEY);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        let row = table.cursor_row(cx)?;
        let key = row.map(|row| table.key(cx, row)).transpose()?;
        Ok(GenericOutput::Option(key))
    }
}

struct ValueAt;

impl GenericNativeFn for ValueAt {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), U64, U64];
    const RESULT: GenericResult = GenericResult::Value(VALUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        let row = table
            .cursor_row(cx)?
            .ok_or(NativeFault::Failed("HashMap iterator index out of bounds"))?;
        table.value(cx, row).map(GenericOutput::Value)
    }
}
