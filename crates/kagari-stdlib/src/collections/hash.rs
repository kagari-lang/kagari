//! Native bindings for the authored `HashMap<K, V>` and `HashSet<T>`.

mod debug;
mod equality;
mod index;
pub(crate) mod table;

use kagari_runtime::{
    compact::{
        GenericAdapter, GenericCtx, GenericLane, GenericOutput, GenericParam, GenericResult,
        NativeFault, NativeTarget,
    },
    error::RuntimeError,
    native::bundled::{
        Binding, NativeModule, NativeResult, RequirementCatalog, StorageBinding, hash_requirement,
        partial_eq_requirements,
    },
};
use kagari_types::{
    declaration::FnSignatureCore, language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
};

use self::table::Table;
use super::mutation_result;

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

pub(super) fn register(m: &mut NativeModule) {
    m.storage(StorageBinding::generic::<()>(
        MAP_TARGET,
        &[
            U32_LANE, U32_LANE, U32_LANE, HASH_LANE, KEY_LANE, VALUE_LANE,
        ],
    ));
    m.storage(StorageBinding::generic::<()>(
        SET_TARGET,
        &[U32_LANE, U32_LANE, U32_LANE, HASH_LANE, KEY_LANE],
    ));
    m.extend([
        debug::binding::<MAP>(),
        debug::binding::<SET>(),
        equality::binding::<MAP>(),
        equality::binding::<SET>(),
        Binding::function("map_revision", revision::<MAP>()),
        Binding::function("map_entry_at", entry_at()),
        Binding::function("set_revision", revision::<SET>()),
        Binding::function("set_at", set_at()),
        Binding::method(MAP_IMPL, "new", new::<MAP>()),
        Binding::method(MAP_IMPL, "len", len::<MAP>()),
        Binding::method(MAP_IMPL, "is_empty", is_empty::<MAP>()),
        probe_method(MAP_IMPL, "get", get()),
        probe_method(MAP_IMPL, "contains_key", contains::<MAP>()),
        probe_method(MAP_IMPL, "insert", insert::<MAP, true>()),
        probe_method(MAP_IMPL, "remove", remove::<MAP>()),
        Binding::method(MAP_IMPL, "clear", clear::<MAP, true>()),
        Binding::method(MAP_VIEW, "len", len::<MAP>()),
        Binding::method(MAP_VIEW, "is_empty", is_empty::<MAP>()),
        probe_method(MAP_VIEW, "get", get()),
        probe_method(MAP_VIEW, "contains_key", contains::<MAP>()),
        probe_method(MUTABLE_MAP, "insert", insert::<MAP, false>()),
        probe_method(MUTABLE_MAP, "remove", remove::<MAP>()),
        Binding::method(MUTABLE_MAP, "clear", clear::<MAP, false>()),
        Binding::method(SET_IMPL, "new", new::<SET>()),
        probe_method(SET_IMPL, "from", from_array()),
        Binding::method(SET_IMPL, "len", len::<SET>()),
        Binding::method(SET_IMPL, "is_empty", is_empty::<SET>()),
        probe_method(SET_IMPL, "contains", contains::<SET>()),
        probe_method(SET_IMPL, "insert", insert::<SET, true>()),
        probe_method(SET_IMPL, "remove", remove::<SET>()),
        Binding::method(SET_IMPL, "clear", clear::<SET, true>()),
        Binding::method(SET_VIEW, "len", len::<SET>()),
        Binding::method(SET_VIEW, "is_empty", is_empty::<SET>()),
        probe_method(SET_VIEW, "contains", contains::<SET>()),
        probe_method(MUTABLE_SET, "insert", insert::<SET, false>()),
        probe_method(MUTABLE_SET, "remove", remove::<SET>()),
        Binding::method(MUTABLE_SET, "clear", clear::<SET, false>()),
    ]);
}

fn probe_method(header: &str, name: &str, operation: GenericAdapter) -> Binding {
    Binding::method(header, name, operation).with_requirements(probe_requirements::<false>)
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

fn new<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(&[], GenericResult::Value(owner_param(MAP)), |cx| {
        cx.alloc(()).map(GenericOutput::Value)
    })
}

fn from_array() -> GenericAdapter {
    GenericAdapter::plain(
        &[GenericParam::Array(0)],
        GenericResult::Value(owner_param(SET)),
        |cx| {
            let source = cx.arg(0)?;
            let len = cx.array_len(&source)?;
            let owner = cx.alloc(())?;
            let table = Table::from_owner(cx, owner, SET)?;
            for index in 0..len {
                cx.check_cancel()?;
                cx.with_temp_scope(|row| {
                    // Hash or Eq may replace source elements, including this one.
                    let key = row.array_get(&source, index)?;
                    let probe = table.probe(row, &key)?;
                    table.commit_insert(row, probe, &key, None)
                })?;
            }
            Ok(GenericOutput::Value(owner))
        },
    )
}

fn len<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP)] },
        GenericResult::Value(U64),
        |cx| {
            let len = Table::new(cx, MAP)?.len(cx)?;
            cx.scalar(len as u64).map(GenericOutput::Value)
        },
    )
}

fn is_empty<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(const { &[owner_param(MAP)] }, BOOL, |cx| {
        let len = Table::new(cx, MAP)?.len(cx)?;
        cx.scalar(len == 0).map(GenericOutput::Value)
    })
}

fn get() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP), KEY] },
        GenericResult::Option(VALUE),
        |cx| {
            let table = Table::new(cx, MAP)?;
            let key = cx.arg(1)?;
            let hit = table.probe(cx, &key)?.hit();
            let value = hit.map(|hit| table.value(cx, hit.row)).transpose()?;
            Ok(GenericOutput::Option(value))
        },
    )
}

fn contains<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(const { &[owner_param(MAP), KEY] }, BOOL, |cx| {
        let table = Table::new(cx, MAP)?;
        let key = cx.arg(1)?;
        let hit = table.probe(cx, &key)?.hit();
        cx.scalar(hit.is_some()).map(GenericOutput::Value)
    })
}

fn insert<const MAP: bool, const FLUENT: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        const {
            if MAP {
                &[owner_param(MAP), KEY, VALUE]
            } else {
                &[owner_param(SET), KEY]
            }
        },
        mutation_result(owner_param(MAP), FLUENT),
        |cx| {
            let table = Table::new(cx, MAP)?;
            table.check_edit(cx)?;
            let key = cx.arg(1)?;
            let probe = table.probe(cx, &key)?;
            let value = if MAP { Some(cx.arg(2)?) } else { None };
            let out = edit_result::<FLUENT>(cx, &table)?;
            table.commit_insert(cx, probe, &key, value.as_ref())?;
            Ok(out)
        },
    )
}

fn remove<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP), KEY] },
        if MAP {
            GenericResult::Option(VALUE)
        } else {
            BOOL
        },
        |cx| {
            let table = Table::new(cx, MAP)?;
            table.check_edit(cx)?;
            let key = cx.arg(1)?;
            let hit = table.probe(cx, &key)?.hit();
            let out = if MAP {
                GenericOutput::Option(
                    hit.as_ref()
                        .map(|hit| table.value(cx, hit.row))
                        .transpose()?,
                )
            } else {
                GenericOutput::Value(cx.scalar(hit.is_some())?)
            };
            if let Some(hit) = hit {
                table.remove(cx, hit)?;
            }
            Ok(out)
        },
    )
}

fn clear<const MAP: bool, const FLUENT: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP)] },
        mutation_result(owner_param(MAP), FLUENT),
        |cx| {
            let table = Table::new(cx, MAP)?;
            table.check_edit(cx)?;
            let out = edit_result::<FLUENT>(cx, &table)?;
            table.clear(cx)?;
            Ok(out)
        },
    )
}

fn edit_result<'a, const FLUENT: bool>(
    cx: &GenericCtx<'a, '_>,
    table: &Table<'a>,
) -> Result<GenericOutput<'a>, NativeFault> {
    let value = if FLUENT {
        table.receiver()
    } else {
        cx.scalar(())?
    };
    Ok(GenericOutput::Value(value))
}

fn revision<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP)] },
        GenericResult::Value(U64),
        |cx| {
            let revision = Table::new(cx, MAP)?.revision(cx)?;
            cx.scalar(revision).map(GenericOutput::Value)
        },
    )
}

fn set_at() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(SET), U64, U64] },
        GenericResult::Option(KEY),
        |cx| {
            let table = Table::new(cx, SET)?;
            let index = cx.scalar_arg(1)?;
            let revision = cx.scalar_arg(2)?;
            let row = table.cursor_row(cx, index, revision)?;
            let key = row.map(|row| table.key(cx, row)).transpose()?;
            Ok(GenericOutput::Option(key))
        },
    )
}

fn entry_at() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP), U64, U64] },
        GenericResult::OptionPair(&[KEY, VALUE]),
        |cx| {
            let table = Table::new(cx, MAP)?;
            let index = cx.scalar_arg(1)?;
            let revision = cx.scalar_arg(2)?;
            let entry = match table.cursor_row(cx, index, revision)? {
                Some(row) => {
                    let (key, value) = table.entry(cx, row.0)?;
                    Some([key, value])
                }
                None => None,
            };
            Ok(GenericOutput::OptionPair(entry))
        },
    )
}
