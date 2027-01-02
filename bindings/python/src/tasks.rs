use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Wake, Waker},
};

use kagari::{
    DynamicCompletion, DynamicTask, Runtime, ValType, Value,
    advanced::{CancellationToken, HostError},
};
use parking_lot::Mutex;
use pyo3::{
    Bound, Py, PyAny, PyResult, Python, exceptions::PyRuntimeError, pyclass, pymethods,
    types::PyAnyMethods,
};

use crate::{
    actor::owned,
    fault,
    values::{input, output},
};

pub(crate) struct Notify(pub(crate) Py<PyAny>);

impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        Python::try_attach(|py| {
            if let Err(e) = self.0.call0(py) {
                e.write_unraisable(py, Some(self.0.bind(py)));
            }
        });
    }
}

#[pyclass(frozen)]
pub(crate) struct Task {
    task: Mutex<Option<Arc<DynamicTask>>>,
}

impl Task {
    pub(crate) fn new(task: DynamicTask) -> Self {
        Self {
            task: Mutex::new(Some(Arc::new(task))),
        }
    }

    pub(crate) fn take(&self, rt: &mut Runtime) -> PyResult<Value> {
        let task = {
            let mut slot = self.task.lock();
            if slot.as_ref().is_some_and(|task| !task.is_ready()) {
                return Err(PyRuntimeError::new_err("task pending"));
            }
            slot.take()
                .ok_or_else(|| PyRuntimeError::new_err("task consumed"))?
        };
        let value = rt
            .read_dynamic_task(&task)
            .map_err(fault)?
            .ok_or_else(|| PyRuntimeError::new_err("missing task result"))?;
        owned(rt, value)
    }
}

#[pymethods]
impl Task {
    fn poll(&self) -> PyResult<bool> {
        self.task
            .lock()
            .as_ref()
            .map(|task| task.is_ready())
            .ok_or_else(|| PyRuntimeError::new_err("task consumed"))
    }

    fn cancel(&self, py: Python<'_>) {
        // Cancellation can synchronously notify a waker, including Python code.
        let task = self.task.lock().clone();
        if let Some(task) = task {
            py.detach(|| task.cancel());
        }
    }
}

#[pyclass(frozen)]
struct Subscription {
    _subscription: Box<dyn Send + Sync>,
}

#[pyclass(frozen)]
struct Completer {
    token: CancellationToken,
    endpoint: DynamicCompletion,
    result: ValType,
    claimed: AtomicBool,
}

impl Completer {
    fn finish(
        &self,
        py: Python<'_>,
        action: impl FnOnce(&DynamicCompletion) -> PyResult<bool> + Send,
    ) -> PyResult<&'static str> {
        if self.claimed.swap(true, Ordering::AcqRel) {
            return Ok("AlreadyCompleted");
        }
        py.detach(|| action(&self.endpoint))
            .map(|accepted| if accepted { "Accepted" } else { "Retired" })
    }
}

#[pymethods]
impl Completer {
    #[getter]
    fn cancelled(&self) -> bool {
        self.token.check().is_err()
    }

    fn on_cancel(&self, py: Python<'_>, callback: Py<PyAny>) -> Subscription {
        let sub = py.detach(|| {
            self.token
                .subscribe(Waker::from(Arc::new(Notify(callback))))
        });
        Subscription {
            _subscription: Box::new(sub),
        }
    }

    fn resolve(&self, py: Python<'_>, value: &Bound<'_, PyAny>) -> PyResult<&'static str> {
        let value = input(&self.result, value)?;
        self.finish(py, |done| done.complete(value).map_err(fault))
    }

    fn reject(&self, py: Python<'_>, message: String) -> PyResult<&'static str> {
        self.finish(py, |done| Ok(done.fail(HostError::new(message))))
    }

    fn cancel(&self, py: Python<'_>) -> PyResult<&'static str> {
        self.finish(py, |done| Ok(done.cancel()))
    }
}

pub(crate) fn start(
    callback: &Py<PyAny>,
    result: &ValType,
    values: Vec<Value>,
    token: CancellationToken,
    endpoint: DynamicCompletion,
) {
    Python::attach(|py| {
        let done = Completer {
            token,
            endpoint,
            result: result.clone(),
            claimed: AtomicBool::new(false),
        };
        let Ok(done) = Py::new(py, done) else { return };
        let args = values
            .into_iter()
            .map(|v| output(py, v))
            .collect::<PyResult<Vec<_>>>();
        if let Err(err) = args.and_then(|args| callback.bind(py).call1((&done, args))) {
            let _ = done.get().reject(py, err.to_string());
        }
    });
}
