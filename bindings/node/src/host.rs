use std::{cell::RefCell, result::Result as RustResult, sync::Arc};

use kagari::{
    DynamicHostTypeId, DynamicRegisteredHost, Func, ModuleBuilder, NativeCtx, NativeFault,
    NativeModule, Program, Value,
    advanced::{CancellationToken, DynamicHostField, DynamicHostMethod, HostError},
};
use napi::{
    Error, Result,
    bindgen_prelude::{External, ExternalRef, Function},
};
use napi_derive::napi;
use parking_lot::Mutex;
use scoped_tls_hkt::scoped_thread_local;

use crate::{
    actor::{Actor, owned},
    engine::Signature,
    error, fault, sdk,
    tasks::Completion,
    values::{Input, Lease, Output, Spec, args},
};

#[napi(object, object_from_js = false)]
pub struct Request {
    pub id: u32,
    pub receiver: u32,
    pub args: Vec<Output>,
    pub done: Option<External<Arc<Completion>>>,
}

pub(crate) type Dispatch<'a> = Function<'a, Request, Input>;
pub(crate) type Call = Option<(Value, Vec<Value>)>;
pub(crate) type Invoke<'a> = dyn Fn(Call) -> Result<Value> + 'a;
type Route<'a> = dyn Fn(Request, Option<&Invoke<'_>>) -> Result<Value> + 'a;

// NativeCtx remains on its owning stack. Nested calls shadow both the
// dispatcher and active frame; JS stores no borrowed Rust references.
scoped_thread_local!(static ROUTE: for<'a> &'a Route<'a>);
scoped_thread_local!(static ACTIVE: for<'a> &'a Invoke<'a>);

pub(crate) fn routed<R>(route: &Route<'_>, run: impl FnOnce() -> R) -> R {
    ROUTE.set(route, run)
}

pub(crate) fn deliver(
    dispatch: &Dispatch<'_>,
    request: Request,
    invoke: Option<&Invoke<'_>>,
) -> Result<Value> {
    let inactive = |_| Err(error("inactive callback context"));
    ACTIVE.set(invoke.unwrap_or(&inactive), || {
        dispatch.call(request)?.value()
    })
}

pub(crate) fn local<R>(dispatch: Dispatch<'_>, run: impl FnOnce() -> R) -> R {
    routed(&|request, invoke| deliver(&dispatch, request, invoke), run)
}

fn send(
    id: u32,
    receiver: u32,
    values: Vec<Value>,
    done: Option<Arc<Completion>>,
    invoke: Option<&Invoke<'_>>,
) -> Result<Value> {
    let request = Request {
        id,
        receiver,
        args: values.into_iter().map(Into::into).collect(),
        done: done.map(External::new),
    };
    if !ROUTE.is_set() {
        return Err(error("no JS dispatcher"));
    }
    ROUTE.with(|route| route(request, invoke))
}

fn native(e: NativeFault) -> Error {
    match e {
        NativeFault::Execution(e) => fault((*e).clone()),
        e => error(format!("{e:?}")),
    }
}

fn failed(e: Error) -> NativeFault {
    NativeFault::dynamic_host(e.reason)
}

fn sync(ctx: &mut NativeCtx<'_, '_>, id: u32, values: &[Value]) -> RustResult<Value, NativeFault> {
    let receiver = *ctx.actor_data::<u32>()?;
    let values = values
        .iter()
        .map(|v| match v {
            Value::StringRoot(text) => Ok(Value::String(ctx.dynamic_string(text)?.to_owned())),
            v => Ok(v.clone()),
        })
        .collect::<RustResult<Vec<_>, NativeFault>>()?;
    let frame = RefCell::new(ctx);
    let invoke = |call: Call| {
        let mut cx = frame
            .try_borrow_mut()
            .map_err(|_| error("inactive callback context"))?;
        let Some((root, values)) = call else {
            return cx
                .dynamic_check_cancel()
                .map(|()| Value::Unit)
                .map_err(native);
        };
        match cx.call_dynamic_callback(&root, &values).map_err(native)? {
            Value::StringRoot(text) => Ok(Value::String(
                cx.dynamic_string(&text).map_err(native)?.to_owned(),
            )),
            v => Ok(v),
        }
    };
    send(id, receiver, values, None, Some(&invoke)).map_err(failed)
}

#[napi(catch_unwind)]
fn reenter(values: Vec<Input>, root: Option<&External<Lease>>) -> Result<Output> {
    if !ACTIVE.is_set() {
        return Err(error("inactive callback context"));
    }
    let values = args(values)?;
    let call = root.map(|r| r.get()).transpose()?.map(|r| (r, values));
    ACTIVE.with(|invoke| invoke(call).map(Into::into))
}

#[napi(catch_unwind)]
fn callback(
    actor: &External<Actor>,
    root: &External<Lease>,
    values: Vec<Input>,
    cancel: &External<CancellationToken>,
    dispatch: Dispatch,
) -> Result<Output> {
    let values = args(values)?;
    local(dispatch, || {
        actor.run(|rt| {
            let value = rt
                .call_dynamic_callback(&root.get()?, &values, cancel)
                .map_err(fault)?;
            owned(rt, value).map(Into::into)
        })
    })
}

#[napi(catch_unwind)]
fn module_builder(path: String) -> External<Option<ModuleBuilder>> {
    External::new(Some(NativeModule::builder(path)))
}

fn builder(module: &mut External<Option<ModuleBuilder>>) -> Result<&mut ModuleBuilder> {
    module
        .as_mut()
        .as_mut()
        .ok_or_else(|| error("module consumed"))
}

#[napi(catch_unwind)]
fn add_function(
    module: &mut External<Option<ModuleBuilder>>,
    name: String,
    sig: Signature,
    id: u32,
    pending: bool,
) -> Result<()> {
    let params = sig
        .params
        .iter()
        .map(Spec::provider)
        .collect::<Result<Vec<_>>>()?;
    let ret = sig.ret.provider()?;
    if pending {
        builder(module)?.dynamic_pending_func(
            &name,
            &params,
            ret.clone(),
            move |values, token, endpoint| {
                let done = Completion::new(token, endpoint, ret.clone());
                if let Err(e) = send(id, 0, values, Some(done.clone()), None) {
                    let _ = done.reject(e.reason);
                }
            },
        )
    } else {
        builder(module)?.dynamic_func(&name, &params, ret, move |ctx, values| {
            sync(ctx, id, values)
        })
    }
    .map_err(sdk)
}

type Slot = Arc<Mutex<Value>>;

pub(crate) struct Object {
    id: u32,
    fields: Vec<Slot>,
}

#[napi(catch_unwind)]
fn slot(value: Input) -> Result<External<Slot>> {
    Ok(External::new(Arc::new(Mutex::new(value.value()?))))
}

#[napi(catch_unwind)]
fn read_slot(slot: &External<Slot>) -> Output {
    slot.lock().clone().into()
}

#[napi(catch_unwind)]
fn set_slot(slot: &External<Slot>, value: Input) -> Result<()> {
    let value = value.value()?;
    let mut old = slot.lock();
    if old.ty() != value.ty() {
        return Err(error("invalid field type"));
    }
    *old = value;
    Ok(())
}

#[napi(object, object_to_js = false)]
pub struct Field {
    pub name: String,
    pub ty: Spec,
    pub prepare: Option<u32>,
}

impl Object {
    fn field(&self, index: usize) -> RustResult<&Slot, HostError> {
        self.fields
            .get(index)
            .ok_or_else(|| HostError::new("missing Host field"))
    }
}

#[napi(catch_unwind)]
fn add_host(
    module: &mut External<Option<ModuleBuilder>>,
    name: String,
    fields: Vec<Field>,
) -> Result<()> {
    let fields = fields
        .into_iter()
        .enumerate()
        .map(|(index, spec)| {
            let field =
                DynamicHostField::new(spec.name, spec.ty.provider()?, move |obj: &Object| {
                    Ok(obj.field(index)?.lock().clone())
                });
            let Some(id) = spec.prepare else {
                return Ok(field);
            };
            Ok(field.with_setter(move |obj, value| {
                let slot = obj.field(index)?.clone();
                send(id, obj.id, vec![value.clone()], None, None)
                    .map_err(|e| HostError::new(e.reason))?;
                // Commit after the SDK's cancellation and authority checks. No JS
                // code runs with the unique receiver borrow during this phase.
                Ok(move |_: &mut Object| {
                    *slot.lock() = value;
                })
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    builder(module)?
        .dynamic_host_type::<Object>(&name, fields)
        .map_err(sdk)
}

#[napi(catch_unwind)]
fn add_method(
    module: &mut External<Option<ModuleBuilder>>,
    owner: String,
    name: String,
    sig: Signature,
    id: u32,
    unique: bool,
) -> Result<()> {
    let params = sig
        .params
        .iter()
        .map(Spec::provider)
        .collect::<Result<Vec<_>>>()?;
    let call = move |obj: &Object, values: &[Value]| {
        send(id, obj.id, values.to_vec(), None, None).map_err(failed)
    };
    let method = if unique {
        DynamicHostMethod::Unique(Box::new(move |obj, values| call(obj, values)))
    } else {
        DynamicHostMethod::Shared(Box::new(call))
    };
    builder(module)?
        .dynamic_host_method(&owner, &name, &params, sig.ret.provider()?, method)
        .map_err(sdk)
}

type HostType = DynamicHostTypeId<Object>;

#[napi(catch_unwind)]
fn host_type(program: &External<Program>, path: String) -> Result<External<HostType>> {
    program
        .dynamic_host_type(&path)
        .map(External::new)
        .map_err(sdk)
}

#[napi(object, object_to_js = false)]
pub struct Receiver {
    pub id: u32,
    pub slots: Vec<ExternalRef<Slot>>,
}

impl From<Receiver> for Object {
    fn from(obj: Receiver) -> Self {
        Self {
            id: obj.id,
            fields: obj.slots.iter().map(|s| (**s).clone()).collect(),
        }
    }
}

#[napi(catch_unwind)]
fn register(
    actor: &External<Actor>,
    ty: &External<HostType>,
    obj: Receiver,
) -> Result<External<DynamicRegisteredHost>> {
    actor.run(|rt| {
        rt.register_dynamic_host(ty, Object::from(obj))
            .map(External::new)
            .map_err(fault)
    })
}

#[napi(catch_unwind)]
fn root_host(actor: &External<Actor>, reg: &External<DynamicRegisteredHost>) -> Result<Output> {
    actor.run(|rt| {
        rt.root_dynamic_host(reg)
            .map(|v| Value::Host(v).into())
            .map_err(fault)
    })
}

#[napi(catch_unwind)]
fn remove(actor: &External<Actor>, reg: &External<DynamicRegisteredHost>) -> Result<()> {
    actor.run(|rt| rt.remove_dynamic_host(reg).map_err(fault))
}

#[napi(catch_unwind)]
fn scoped(
    actor: &External<Actor>,
    func: &External<Func>,
    ty: &External<HostType>,
    obj: Receiver,
    values: Vec<Input>,
    cancel: &External<CancellationToken>,
    dispatch: Dispatch,
) -> Result<Output> {
    let values = args(values)?;
    local(dispatch, || {
        actor.run(|rt| {
            let value = rt
                .call_dynamic_scoped(func, ty, &mut Object::from(obj), &values, cancel)
                .map_err(fault)?;
            owned(rt, value).map(Into::into)
        })
    })
}
