use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    task::Waker,
};

use kagari::{DriveStatus, Runtime, Value, advanced::StringRoot};
use parking_lot::{ArcMutexGuard, Mutex, RawMutex};
use pyo3::{
    Bound, Py, PyAny, PyResult, Python,
    exceptions::{PyRuntimeError, PyTypeError},
    pyclass, pymethods,
    types::PyTuple,
};

use crate::{
    BusyError, Cancel, Trap, Unsupported,
    buffer::Export,
    engine::Function,
    fault,
    host::{HostType, Registration},
    sdk,
    tasks::{Notify, Task},
    token,
    values::{Descriptor, Lease, args, input, output, tag, types},
};

pub(crate) type Guard = ArcMutexGuard<RawMutex, Option<Runtime>>;

#[pyclass(frozen, skip_from_py_object)]
#[derive(Clone)]
pub(crate) struct Actor(Arc<Mutex<Option<Runtime>>>);

impl Actor {
    pub(crate) fn new(rt: Runtime) -> Self {
        Self(Arc::new(Mutex::new(Some(rt))))
    }

    pub(crate) fn lock(&self) -> PyResult<Guard> {
        self.0
            .try_lock_arc()
            .ok_or_else(|| BusyError::new_err("actor executing or array exported"))
    }

    fn run<R: Send>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut Runtime) -> PyResult<R> + Send,
    ) -> PyResult<R> {
        py.detach(|| {
            let mut guard = self.lock()?;
            let rt = open(&mut guard)?;
            match catch_unwind(AssertUnwindSafe(|| f(rt))) {
                Ok(out) => out,
                Err(_) => {
                    guard.take();
                    Err(Trap::new_err("actor panicked and was closed"))
                }
            }
        })
    }
}

pub(crate) fn open(guard: &mut Guard) -> PyResult<&mut Runtime> {
    guard
        .as_mut()
        .ok_or_else(|| PyRuntimeError::new_err("actor closed"))
}

pub(crate) fn owned(rt: &mut Runtime, v: Value) -> PyResult<Value> {
    if let Value::StringRoot(text) = v {
        rt.snapshot(&text).map(Value::String).map_err(fault)
    } else {
        Ok(v)
    }
}

#[pymethods]
impl Actor {
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| {
            self.lock()?.take();
            Ok(())
        })
    }

    fn data(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(open(&mut self.lock()?)?
            .actor_data::<Py<PyAny>>()
            .expect("actor data installed")
            .clone_ref(py))
    }

    fn set_data(&self, py: Python<'_>, data: Py<PyAny>) -> PyResult<()> {
        self.run(py, |rt| {
            *rt.actor_data_mut::<Py<PyAny>>()
                .expect("actor data installed") = data;
            Ok(())
        })
    }

    fn collect(&self, py: Python<'_>) -> PyResult<()> {
        self.run(py, |rt| rt.collect_idle().map_err(fault))
    }

    fn call(
        &self,
        py: Python<'_>,
        func: &Function,
        values: &Bound<'_, PyTuple>,
        cancel: Option<&Cancel>,
    ) -> PyResult<Py<PyAny>> {
        let values = args(func.0.params(), values)?;
        output(
            py,
            self.run(py, |rt| {
                rt.call_dynamic_with_cancel(&func.0, &values, &token(cancel))
                    .map_err(fault)
            })?,
        )
    }

    fn entry(&self, py: Python<'_>, cancel: Option<&Cancel>) -> PyResult<(Py<PyAny>, bool)> {
        let (v, err) = self.run(py, |rt| {
            let token = token(cancel);
            let entry = rt.run_entry_with_cancel(&token).map_err(fault)?;
            rt.entry_dynamic(&entry, &token)
                .map_err(fault)?
                .ok_or_else(|| Unsupported::new_err("unsupported entry payload"))
        })?;
        Ok((output(py, v)?, err))
    }

    fn field(
        &self,
        py: Python<'_>,
        root: &Lease,
        name: &str,
        cancel: Option<&Cancel>,
    ) -> PyResult<(String, Py<PyAny>)> {
        let Value::Struct(s) = &root.0 else {
            return Err(PyTypeError::new_err("expected struct"));
        };
        let v = self.run(py, |rt| {
            let value = rt
                .get_struct_field_dynamic_rooted(s, name, &token(cancel))
                .map_err(|e| sdk(e.into()))?;
            owned(rt, value)
        })?;
        Ok((tag(&v.ty()), output(py, v)?))
    }

    fn set_field(
        &self,
        py: Python<'_>,
        root: &Lease,
        name: &str,
        ty: &Descriptor,
        value: &Bound<'_, PyAny>,
        cancel: Option<&Cancel>,
    ) -> PyResult<()> {
        let Value::Struct(s) = &root.0 else {
            return Err(PyTypeError::new_err("expected struct"));
        };
        let v = input(&ty.0, value)?;
        self.run(py, |rt| {
            let cancel = token(cancel);
            macro_rules! set {
                ($scalar:ty, $value:expr) => {
                    rt.reflect_set_field::<$scalar>(s, name, $value, &cancel)
                };
            }
            match v {
                Value::I8(x) => set!(i8, x),
                Value::I16(x) => set!(i16, x),
                Value::I32(x) => set!(i32, x),
                Value::I64(x) => set!(i64, x),
                Value::U8(x) => set!(u8, x),
                Value::U16(x) => set!(u16, x),
                Value::U32(x) => set!(u32, x),
                Value::U64(x) => set!(u64, x),
                Value::F32(x) => set!(f32, x),
                Value::F64(x) => set!(f64, x),
                Value::Bool(x) => set!(bool, x),
                Value::Char(x) => set!(char, x),
                Value::String(x) => {
                    let text = rt.root_string_with_cancel(&x, &cancel).map_err(fault)?;
                    set!(StringRoot, &text)
                }
                _ => return Err(PyTypeError::new_err("expected scalar or string")),
            }
            .map_err(|e| sdk(e.into()))
        })
    }

    fn register(&self, py: Python<'_>, ty: &HostType, obj: Py<PyAny>) -> PyResult<Registration> {
        self.run(py, |rt| {
            rt.register_dynamic_host(&ty.0, obj)
                .map(Registration)
                .map_err(fault)
        })
    }

    fn root(&self, py: Python<'_>, reg: &Registration) -> PyResult<Lease> {
        self.run(py, |rt| {
            rt.root_dynamic_host(&reg.0)
                .map(|v| Lease(Value::Host(v)))
                .map_err(fault)
        })
    }

    fn remove(&self, py: Python<'_>, reg: &Registration) -> PyResult<()> {
        self.run(py, |rt| rt.remove_dynamic_host(&reg.0).map_err(fault))
    }

    fn scoped(
        &self,
        py: Python<'_>,
        func: &Function,
        ty: &HostType,
        mut obj: Py<PyAny>,
        values: &Bound<'_, PyTuple>,
        cancel: Option<&Cancel>,
    ) -> PyResult<Py<PyAny>> {
        let params = func
            .0
            .params()
            .get(1..)
            .ok_or_else(|| PyTypeError::new_err("missing Host receiver"))?;
        let values = args(params, values)?;
        output(
            py,
            self.run(py, |rt| {
                rt.call_dynamic_scoped(&func.0, &ty.0, &mut obj, &values, &token(cancel))
                    .map_err(fault)
            })?,
        )
    }

    fn callback(
        &self,
        py: Python<'_>,
        root: &Lease,
        params: Vec<Descriptor>,
        values: &Bound<'_, PyTuple>,
        cancel: Option<&Cancel>,
    ) -> PyResult<Py<PyAny>> {
        let values = args(&types(&params), values)?;
        let v = self.run(py, |rt| {
            let v = rt
                .call_dynamic_callback(&root.0, &values, &token(cancel))
                .map_err(fault)?;
            owned(rt, v)
        })?;
        output(py, v)
    }

    fn export(&self, root: &Lease, ty: &Descriptor, writable: bool) -> Export {
        Export::new(self.clone(), root.0.clone(), ty.0.clone(), writable)
    }

    fn submit(
        &self,
        py: Python<'_>,
        func: &Function,
        values: &Bound<'_, PyTuple>,
        cancel: Option<&Cancel>,
    ) -> PyResult<Task> {
        let values = args(func.0.params(), values)?;
        self.run(py, |rt| {
            rt.submit_dynamic_with_cancel(&func.0, &values, &token(cancel))
                .map(Task::new)
                .map_err(fault)
        })
    }

    fn drive(&self, py: Python<'_>) -> PyResult<&'static str> {
        self.run(py, |rt| {
            Ok(match rt.drive_ready().map_err(fault)? {
                DriveStatus::Idle => "Idle",
                DriveStatus::Runnable => "Runnable",
                DriveStatus::Waiting => "Waiting",
            })
        })
    }

    fn arm(&self, py: Python<'_>, wake: Py<PyAny>) -> PyResult<()> {
        self.run(py, |rt| {
            rt.set_task_waker(Waker::from(Arc::new(Notify(wake))));
            Ok(())
        })
    }

    fn take(&self, py: Python<'_>, task: &Task) -> PyResult<Py<PyAny>> {
        output(py, self.run(py, |rt| task.take(rt))?)
    }
}
