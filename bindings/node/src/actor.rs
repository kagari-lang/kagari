use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use kagari::{
    Func, Program, Runtime, Value,
    advanced::{CancellationToken, StringRoot},
};
use napi::{
    Result,
    bindgen_prelude::{External, Uint8Array},
};
use napi_derive::napi;
use parking_lot::Mutex;

use crate::{
    error, fault,
    host::{Dispatch, local},
    sdk,
    values::{Input, Lease, Output, args},
};

#[derive(Clone)]
pub(crate) struct Actor(Arc<Mutex<Option<Runtime>>>);

impl Actor {
    pub(crate) fn run<R>(&self, f: impl FnOnce(&mut Runtime) -> Result<R>) -> Result<R> {
        let mut guard = self
            .0
            .try_lock()
            .ok_or_else(|| error("Busy:actor executing"))?;
        let rt = guard.as_mut().ok_or_else(|| error("actor closed"))?;
        match catch_unwind(AssertUnwindSafe(|| f(rt))) {
            Ok(result) => result,
            Err(_) => {
                guard.take();
                Err(error("Panic:actor panicked and was closed"))
            }
        }
    }
}

pub(crate) fn owned(rt: &mut Runtime, value: Value) -> Result<Value> {
    if let Value::StringRoot(text) = value {
        rt.snapshot(&text).map(Value::String).map_err(fault)
    } else {
        Ok(value)
    }
}

#[napi(catch_unwind)]
fn actor(program: &External<Program>, fixed: bool) -> External<Actor> {
    let rt = if fixed {
        program.fixed_actor_with_data(0u32)
    } else {
        program.actor_with_data(0u32)
    };
    External::new(Actor(Arc::new(Mutex::new(Some(rt)))))
}

#[napi(catch_unwind)]
fn close(actor: &External<Actor>) -> Result<()> {
    actor
        .0
        .try_lock()
        .ok_or_else(|| error("Busy:actor executing"))?
        .take();
    Ok(())
}

#[napi(catch_unwind)]
fn data(actor: &External<Actor>, id: Option<u32>) -> Result<u32> {
    actor.run(|rt| {
        let data = rt
            .actor_data_mut::<u32>()
            .ok_or_else(|| error("missing actor data"))?;
        if let Some(id) = id {
            *data = id;
        }
        Ok(*data)
    })
}

#[napi(catch_unwind)]
fn collect(actor: &External<Actor>) -> Result<()> {
    actor.run(|rt| rt.collect_idle().map_err(fault))
}

#[napi(catch_unwind)]
fn call(
    actor: &External<Actor>,
    func: &External<Func>,
    values: Vec<Input>,
    cancel: &External<CancellationToken>,
    dispatch: Dispatch,
) -> Result<Output> {
    let values = args(values)?;
    local(dispatch, || {
        actor.run(|rt| {
            rt.call_dynamic_with_cancel(func, &values, cancel)
                .map(Into::into)
                .map_err(fault)
        })
    })
}

#[napi(object, object_from_js = false)]
pub struct Entry {
    pub value: Output,
    pub is_err: bool,
}

#[napi(catch_unwind)]
fn entry(
    actor: &External<Actor>,
    cancel: &External<CancellationToken>,
    dispatch: Dispatch,
) -> Result<Entry> {
    local(dispatch, || {
        actor.run(|rt| {
            let entry = rt.run_entry_with_cancel(cancel).map_err(fault)?;
            let (value, is_err) = rt
                .entry_dynamic(&entry, cancel)
                .map_err(fault)?
                .ok_or_else(|| error("Unsupported:entry payload"))?;
            Ok(Entry {
                value: value.into(),
                is_err,
            })
        })
    })
}

#[napi(catch_unwind)]
fn field(
    actor: &External<Actor>,
    root: &External<Lease>,
    name: String,
    cancel: &External<CancellationToken>,
) -> Result<Output> {
    let Value::Struct(s) = &root.get()? else {
        return Err(error("expected struct"));
    };
    actor.run(|rt| {
        let value = rt
            .get_struct_field_dynamic_rooted(s, &name, cancel)
            .map_err(|e| sdk(e.into()))?;
        owned(rt, value).map(Into::into)
    })
}

#[napi(catch_unwind)]
fn set_field(
    actor: &External<Actor>,
    root: &External<Lease>,
    name: String,
    value: Input,
    cancel: &External<CancellationToken>,
) -> Result<()> {
    let Value::Struct(s) = &root.get()? else {
        return Err(error("expected struct"));
    };
    let value = value.value()?;
    actor.run(|rt| {
        macro_rules! set {
            ($ty:ty,$v:expr) => {
                rt.reflect_set_field::<$ty>(s, &name, $v, cancel)
            };
        }
        match value {
            Value::I8(v) => set!(i8, v),
            Value::I16(v) => set!(i16, v),
            Value::I32(v) => set!(i32, v),
            Value::I64(v) => set!(i64, v),
            Value::U8(v) => set!(u8, v),
            Value::U16(v) => set!(u16, v),
            Value::U32(v) => set!(u32, v),
            Value::U64(v) => set!(u64, v),
            Value::F32(v) => set!(f32, v),
            Value::F64(v) => set!(f64, v),
            Value::Bool(v) => set!(bool, v),
            Value::Char(v) => set!(char, v),
            Value::String(v) => {
                let text = rt.root_string_with_cancel(&v, cancel).map_err(fault)?;
                set!(StringRoot, &text)
            }
            _ => return Err(error("expected scalar or string")),
        }
        .map_err(|e| sdk(e.into()))
    })
}

#[napi(catch_unwind)]
fn array(
    actor: &External<Actor>,
    root: &External<Lease>,
    kind: String,
    write: Option<Uint8Array>,
) -> Result<Uint8Array> {
    actor.run(|rt| {
        let root = &root.get()?;
        // Native-endian numeric representations; no JS call or JS view during a loan.
        macro_rules! copy {
            ($ty:ty) => {{
                if let Some(bytes) = write {
                    let dst = rt.borrow_dynamic_array_mut::<$ty>(root).map_err(fault)?;
                    if bytes.len() != size_of_val(dst) {
                        return Err(error("array length mismatch"));
                    }
                    for (item, chunk) in dst.iter_mut().zip(bytes.chunks_exact(size_of::<$ty>())) {
                        *item = <$ty>::from_ne_bytes(chunk.try_into().expect("exact chunk"));
                    }
                    Vec::new()
                } else {
                    rt.borrow_dynamic_array::<$ty>(root)
                        .map_err(fault)?
                        .iter()
                        .flat_map(|v| v.to_ne_bytes())
                        .collect::<Vec<u8>>()
                }
            }};
        }
        let bytes = match kind.as_str() {
            "i8" => copy!(i8),
            "i16" => copy!(i16),
            "i32" => copy!(i32),
            "i64" => copy!(i64),
            "u8" => copy!(u8),
            "u16" => copy!(u16),
            "u32" => copy!(u32),
            "u64" => copy!(u64),
            "f32" => copy!(f32),
            "f64" => copy!(f64),
            _ => return Err(error("expected numeric element")),
        };
        Ok(bytes.into())
    })
}
