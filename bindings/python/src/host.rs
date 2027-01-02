use std::{cell::RefCell, sync::Arc};

use kagari::{
    DynamicHostTypeId, DynamicRegisteredHost, ModuleBuilder, NativeCtx, NativeFault, NativeModule,
    ValType, Value,
    advanced::{DynamicHostField, DynamicHostMethod, HostError},
};
use parking_lot::Mutex;
use pyo3::{
    Bound, Py, PyAny, PyErr, PyResult, Python,
    exceptions::PyRuntimeError,
    pyclass, pymethods,
    types::{PyAnyMethods, PyTuple},
};
use scoped_tls_hkt::scoped_thread_local;

use crate::{
    Trap, fault, sdk,
    tasks::start,
    values::{Descriptor, Lease, args, input, output, types},
};

type Object = Py<PyAny>;

#[pyclass(frozen)]
pub(crate) struct HostType(pub(crate) DynamicHostTypeId<Object>);

#[pyclass(frozen)]
pub(crate) struct Registration(pub(crate) DynamicRegisteredHost);

#[pyclass(frozen)]
struct Context {
    id: Arc<()>,
}

// A retained context carries only an identity. The actual frame is scoped to
// this thread, shadowed on nested entry and never stored in a Python object.
type Invoke<'a> = dyn Fn(Option<(&Value, &[Value])>) -> PyResult<Value> + 'a;
scoped_thread_local!(static ACTIVE: for<'a> (&'a Arc<()>, &'a Object, &'a Invoke<'a>));

impl Context {
    fn active<R>(&self, f: impl FnOnce(&Object, &Invoke<'_>) -> PyResult<R>) -> PyResult<R> {
        if !ACTIVE.is_set() {
            return Err(expired());
        }
        ACTIVE.with(|(id, data, invoke)| {
            if !Arc::ptr_eq(id, &self.id) {
                return Err(expired());
            }
            f(data, invoke)
        })
    }

    fn invoke(&self, py: Python<'_>, call: Option<(&Value, &[Value])>) -> PyResult<Value> {
        py.detach(|| self.active(|_, invoke| invoke(call)))
    }
}

#[pymethods]
impl Context {
    #[getter]
    fn data(&self, py: Python<'_>) -> PyResult<Object> {
        self.active(|data, _| Ok(data.clone_ref(py)))
    }

    fn check_cancel(&self, py: Python<'_>) -> PyResult<()> {
        self.invoke(py, None).map(drop)
    }

    fn callback(
        &self,
        py: Python<'_>,
        root: &Lease,
        params: Vec<Descriptor>,
        values: &Bound<'_, PyTuple>,
    ) -> PyResult<Object> {
        let values = args(&types(&params), values)?;
        output(py, self.invoke(py, Some((&root.0, &values)))?)
    }
}

fn expired() -> PyErr {
    PyRuntimeError::new_err("inactive callback context")
}

fn native(err: NativeFault) -> PyErr {
    match err {
        NativeFault::Execution(error) => fault((*error).clone()),
        other => Trap::new_err(format!("{other:?}")),
    }
}

fn failed(err: PyErr) -> NativeFault {
    NativeFault::dynamic_host(err.to_string())
}

fn sync(
    ctx: &mut NativeCtx<'_, '_>,
    callback: &Object,
    values: &[Value],
    result: &ValType,
) -> Result<Value, NativeFault> {
    let data = ctx.actor_data::<Object>()?;
    let data = Python::attach(|py| data.clone_ref(py));
    let id = Arc::new(());
    let context = Context { id: id.clone() };
    let values = values
        .iter()
        .map(|v| match v {
            Value::StringRoot(text) => Ok(Value::String(ctx.dynamic_string(text)?.to_owned())),
            v => Ok(v.clone()),
        })
        .collect::<Result<Vec<_>, NativeFault>>()?;
    let frame = RefCell::new(ctx);
    let invoke = |call: Option<(&Value, &[Value])>| {
        let mut cx = frame.try_borrow_mut().map_err(|_| expired())?;
        let Some((root, values)) = call else {
            return cx
                .dynamic_check_cancel()
                .map(|()| Value::Unit)
                .map_err(native);
        };
        let value = cx.call_dynamic_callback(root, values).map_err(native)?;
        if let Value::StringRoot(text) = value {
            Ok(Value::String(
                cx.dynamic_string(&text).map_err(native)?.to_owned(),
            ))
        } else {
            Ok(value)
        }
    };
    ACTIVE
        .set((&id, &data, &invoke), || {
            Python::attach(|py| {
                let args = values
                    .into_iter()
                    .map(|v| output(py, v))
                    .collect::<PyResult<Vec<_>>>()?;
                let ret = callback.bind(py).call1((context, args))?;
                input(result, &ret)
            })
        })
        .map_err(failed)
}

// The descriptor and the SDK commit closure share a slot. Preparation may
// execute Python, but the unique phase only replaces a validated scalar.
#[pyclass(frozen)]
pub(crate) struct Cell {
    value: Arc<Mutex<Value>>,
    ty: ValType,
}

#[pymethods]
impl Cell {
    #[new]
    fn new(ty: &Descriptor, value: &Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(Self {
            value: Arc::new(Mutex::new(input(&ty.0, value)?)),
            ty: ty.0.clone(),
        })
    }

    fn get(&self, py: Python<'_>) -> PyResult<Object> {
        let value = self.value.lock().clone();
        output(py, value)
    }

    fn set(&self, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let value = input(&self.ty, value)?;
        *self.value.lock() = value;
        Ok(())
    }
}

fn host_error(err: PyErr) -> HostError {
    HostError::new(err.to_string())
}

type FieldSpec = (String, Descriptor, Object, Option<Object>);

#[pyclass]
pub(crate) struct Module(Option<ModuleBuilder>);

impl Module {
    pub(crate) fn take(&mut self) -> PyResult<ModuleBuilder> {
        self.0.take().ok_or_else(expired)
    }

    fn builder(&mut self) -> PyResult<&mut ModuleBuilder> {
        self.0.as_mut().ok_or_else(expired)
    }
}

#[pymethods]
impl Module {
    #[new]
    fn new(path: String) -> Self {
        Self(Some(NativeModule::builder(path)))
    }

    fn function(
        &mut self,
        name: &str,
        params: Vec<Descriptor>,
        result: &Descriptor,
        callback: Object,
        pending: bool,
    ) -> PyResult<()> {
        let result = result.0.clone();
        let params = types(&params);
        let m = self.builder()?;
        if pending {
            m.dynamic_pending_func(name, &params, result.clone(), move |args, token, done| {
                start(&callback, &result, args, token, done)
            })
        } else {
            m.dynamic_func(name, &params, result.clone(), move |ctx, args| {
                sync(ctx, &callback, args, &result)
            })
        }
        .map_err(sdk)
    }

    fn host(&mut self, name: &str, fields: Vec<FieldSpec>) -> PyResult<()> {
        let fields = fields
            .into_iter()
            .map(|(name, ty, get, prepare)| {
                let field = DynamicHostField::new(name, ty.0.clone(), move |receiver: &Object| {
                    Python::attach(|py| {
                        let slot = get.bind(py).call1((receiver,))?.extract::<Py<Cell>>()?;
                        Ok(slot.get().value.lock().clone())
                    })
                    .map_err(host_error)
                });
                let Some(prepare) = prepare else { return field };
                field.with_setter(move |receiver, value| {
                    let slot = Python::attach(|py| {
                        let arg = output(py, value.clone())?;
                        let slot = prepare
                            .bind(py)
                            .call1((receiver, arg))?
                            .extract::<Py<Cell>>()?;
                        Ok(slot.get().value.clone())
                    })
                    .map_err(host_error)?;
                    Ok(move |_: &mut Object| {
                        *slot.lock() = value;
                    })
                })
            })
            .collect();
        self.builder()?
            .dynamic_host_type::<Object>(name, fields)
            .map_err(sdk)
    }

    fn method(
        &mut self,
        owner: &str,
        name: &str,
        params: Vec<Descriptor>,
        result: &Descriptor,
        callback: Object,
        unique: bool,
    ) -> PyResult<()> {
        let result = result.0.clone();
        let ret = result.clone();
        let call = move |obj: &Object, values: &[Value]| {
            Python::attach(|py| {
                let args = values
                    .iter()
                    .map(|v| output(py, v.clone()))
                    .collect::<PyResult<Vec<_>>>()?;
                let response = callback.bind(py).call1((obj, args))?;
                input(&ret, &response)
            })
            .map_err(failed)
        };
        let method = if unique {
            DynamicHostMethod::Unique(Box::new(move |obj, args| call(obj, args)))
        } else {
            DynamicHostMethod::Shared(Box::new(call))
        };
        self.builder()?
            .dynamic_host_method(owner, name, &types(&params), result, method)
            .map_err(sdk)
    }
}
