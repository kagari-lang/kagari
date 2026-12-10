//! Native bindings for the authored `HashMap<K, V>` and `HashSet<T>`.

mod debug;
mod equality;
mod index;
mod table;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericLane, GenericNativeFn, GenericOutput, GenericParam, GenericResult,
        NativeFault, NativeTarget, Scalar,
    },
    error::RuntimeError,
    native::bundled::{
        Binding, NativeResult, RequirementCatalog, StorageBinding, hash_requirement,
        partial_eq_requirements,
    },
};
use kagari_types::{
    declaration::FnSignatureCore, language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
};

use self::table::Table;
use super::{function, method, mutation_result};

const MAP_IMPL: &str = "impl<K, V> HashMap<K, V> where K: Eq + Hash";
const SET_IMPL: &str = "impl<T> HashSet<T> where T: Eq + Hash";
const MAP_VIEW: &str = "impl<K, V> Map<K, V> for HashMap<K, V> where K: Eq + Hash";
const SET_VIEW: &str = "impl<T> Set<T> for HashSet<T> where T: Eq + Hash";
const MUTABLE_MAP: &str = "impl<K, V> MutableMap<K, V> for HashMap<K, V> where K: Eq + Hash";
const MUTABLE_SET: &str = "impl<T> MutableSet<T> for HashSet<T> where T: Eq + Hash";
const MAP: bool = true;
const SET: bool = false;
const MAP_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "HashMap");
const SET_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "HashSet");
const KEY: GenericParam = GenericParam::TypeParam(0);
const VALUE: GenericParam = GenericParam::TypeParam(1);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);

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
        debug::binding::<MAP>(),
        debug::binding::<SET>(),
        equality::binding::<MAP>(),
        equality::binding::<SET>(),
        function::<Revision<MAP>>("map_revision"),
        function::<EntryAt>("map_entry_at"),
        function::<Revision<SET>>("set_revision"),
        function::<SetAt>("set_at"),
        method::<New<MAP>>(MAP_IMPL, "new"),
        method::<Len<MAP>>(MAP_IMPL, "len"),
        method::<IsEmpty<MAP>>(MAP_IMPL, "is_empty"),
        probe_method::<Get>(MAP_IMPL, "get"),
        probe_method::<Contains<MAP>>(MAP_IMPL, "contains_key"),
        probe_method::<Insert<MAP, true>>(MAP_IMPL, "insert"),
        probe_method::<Remove<MAP>>(MAP_IMPL, "remove"),
        method::<Clear<MAP, true>>(MAP_IMPL, "clear"),
        method::<Len<MAP>>(MAP_VIEW, "len"),
        method::<IsEmpty<MAP>>(MAP_VIEW, "is_empty"),
        probe_method::<Get>(MAP_VIEW, "get"),
        probe_method::<Contains<MAP>>(MAP_VIEW, "contains_key"),
        probe_method::<Insert<MAP, false>>(MUTABLE_MAP, "insert"),
        probe_method::<Remove<MAP>>(MUTABLE_MAP, "remove"),
        method::<Clear<MAP, false>>(MUTABLE_MAP, "clear"),
        method::<New<SET>>(SET_IMPL, "new"),
        probe_method::<FromArray>(SET_IMPL, "from"),
        method::<Len<SET>>(SET_IMPL, "len"),
        method::<IsEmpty<SET>>(SET_IMPL, "is_empty"),
        probe_method::<Contains<SET>>(SET_IMPL, "contains"),
        probe_method::<Insert<SET, true>>(SET_IMPL, "insert"),
        probe_method::<Remove<SET>>(SET_IMPL, "remove"),
        method::<Clear<SET, true>>(SET_IMPL, "clear"),
        method::<Len<SET>>(SET_VIEW, "len"),
        method::<IsEmpty<SET>>(SET_VIEW, "is_empty"),
        probe_method::<Contains<SET>>(SET_VIEW, "contains"),
        probe_method::<Insert<SET, false>>(MUTABLE_SET, "insert"),
        probe_method::<Remove<SET>>(MUTABLE_SET, "remove"),
        method::<Clear<SET, false>>(MUTABLE_SET, "clear"),
    ]);
}

fn probe_method<N: GenericNativeFn>(header: &str, name: &str) -> Binding {
    method::<N>(header, name).with_requirements(probe_requirements::<false>)
}

fn probe_requirements<const VALUE_EQ: bool>(
    signature: &FnSignatureCore,
    catalog: &RequirementCatalog,
) -> NativeResult<Vec<NativeCallableRequirement>> {
    let key = signature
        .generic_params
        .first()
        .ok_or_else(|| RuntimeError::metadata_conflict("hash table key parameter"))?
        .as_type();
    let mut requirements = vec![hash_requirement(catalog, key.clone())?];
    let mut receivers = vec![key];
    if VALUE_EQ {
        let value = signature
            .generic_params
            .get(1)
            .ok_or_else(|| RuntimeError::metadata_conflict("hash map value parameter"))?
            .as_type();
        receivers.push(value);
    }
    requirements.extend(partial_eq_requirements(catalog, receivers)?);
    Ok(requirements)
}

fn scalar_arg<T: Scalar>(cx: &mut GenericCtx<'_, '_>, index: usize) -> Result<T, NativeFault> {
    let arg = cx.arg(index)?;
    cx.read_scalar(&arg)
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

struct FromArray;

impl GenericNativeFn for FromArray {
    const PARAMETERS: &'static [GenericParam] = &[GenericParam::Array(0)];
    const RESULT: GenericResult = GenericResult::Value(owner_param(SET));

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let source = cx.arg(0)?;
        let len = cx.array_len(&source)?;
        let owner = cx.alloc(())?;
        let table = Table::from_owner(cx, owner.clone(), SET)?;
        for index in 0..len {
            cx.check_cancel()?;
            cx.with_temp_scope(|row| {
                // Hash or Eq may replace source elements, including this one.
                let key = row.array_get(&source, index)?;
                let (hash, found) = table.probe(row, &key)?;
                if found.is_none() {
                    table.append(row, hash, &key, None)?;
                }
                Ok(())
            })?;
        }
        Ok(GenericOutput::Value(owner))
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

struct IsEmpty<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for IsEmpty<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP)];
    const RESULT: GenericResult = BOOL;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let len = Table::new(cx, MAP)?.len(cx)?;
        cx.scalar(len == 0).map(GenericOutput::Value)
    }
}

struct Get;

impl GenericNativeFn for Get {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), KEY];
    const RESULT: GenericResult = GenericResult::Option(VALUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        let key = cx.arg(1)?;
        let (_, row) = table.probe(cx, &key)?;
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
        let key = cx.arg(1)?;
        let (_, row) = table.probe(cx, &key)?;
        cx.scalar(row.is_some()).map(GenericOutput::Value)
    }
}

struct Insert<const MAP: bool, const FLUENT: bool>;

impl<const MAP: bool, const FLUENT: bool> GenericNativeFn for Insert<MAP, FLUENT> {
    const PARAMETERS: &'static [GenericParam] = if MAP {
        &[owner_param(MAP), KEY, VALUE]
    } else {
        &[owner_param(SET), KEY]
    };
    const RESULT: GenericResult = mutation_result(owner_param(MAP), FLUENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        table.check_edit(cx)?;
        let key = cx.arg(1)?;
        let (hash, row) = table.probe(cx, &key)?;
        let value = if MAP { Some(cx.arg(2)?) } else { None };
        let out = edit_result::<FLUENT>(cx)?;
        match row {
            Some(row) => table.overwrite(cx, row, value.as_ref())?,
            None => table.append(cx, hash, &key, value.as_ref())?,
        }
        Ok(out)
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
        let key = cx.arg(1)?;
        let (hash, row) = table.probe(cx, &key)?;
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

struct Clear<const MAP: bool, const FLUENT: bool>;

impl<const MAP: bool, const FLUENT: bool> GenericNativeFn for Clear<MAP, FLUENT> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP)];
    const RESULT: GenericResult = mutation_result(owner_param(MAP), FLUENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        table.check_edit(cx)?;
        let out = edit_result::<FLUENT>(cx)?;
        table.clear(cx)?;
        Ok(out)
    }
}

fn edit_result<'a, const FLUENT: bool>(
    cx: &mut GenericCtx<'a, '_>,
) -> Result<GenericOutput<'a>, NativeFault> {
    let value = if FLUENT { cx.arg(0)? } else { cx.scalar(())? };
    Ok(GenericOutput::Value(value))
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

struct SetAt;

impl GenericNativeFn for SetAt {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(SET), U64, U64];
    const RESULT: GenericResult = GenericResult::Option(KEY);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, SET)?;
        let index = scalar_arg(cx, 1)?;
        let revision = scalar_arg(cx, 2)?;
        let row = table.cursor_row(cx, index, revision)?;
        let key = row.map(|row| table.key(cx, row)).transpose()?;
        Ok(GenericOutput::Option(key))
    }
}

struct EntryAt;

impl GenericNativeFn for EntryAt {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), U64, U64];
    const RESULT: GenericResult = GenericResult::OptionPair(0, 1);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let table = Table::new(cx, MAP)?;
        let index = scalar_arg(cx, 1)?;
        let revision = scalar_arg(cx, 2)?;
        let entry = match table.cursor_row(cx, index, revision)? {
            Some(row) => Some([table.key(cx, row)?, table.value(cx, row)?]),
            None => None,
        };
        Ok(GenericOutput::OptionPair(entry))
    }
}
