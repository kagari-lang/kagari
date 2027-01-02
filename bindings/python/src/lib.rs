//! Python interface to the public Kagari SDK.
mod actor;
mod buffer;
mod engine;
mod host;
mod tasks;
mod values;

use kagari::{
    Error, ExecutionError, RuntimeErrorKind,
    advanced::{CancellationToken, ReflectionAccessError},
};
use pyo3::{
    Bound, PyErr, PyResult, Python, create_exception,
    exceptions::{PyException, PyRuntimeError},
    pyclass, pymethods, pymodule,
    types::{PyAnyMethods, PyModule, PyModuleMethods},
};

use crate::{
    actor::Actor,
    engine::{Builder, Engine, Program},
    host::{Cell, Module},
    values::{Descriptor, Lease},
};

create_exception!(kagari, KagariError, PyException);
create_exception!(kagari, Trap, KagariError);
create_exception!(kagari, Cancelled, Trap);
create_exception!(kagari, BindError, KagariError);
create_exception!(kagari, UpdateConflict, KagariError);
create_exception!(kagari, Unsupported, KagariError);
create_exception!(kagari, BusyError, PyRuntimeError);

fn fault(error: ExecutionError) -> PyErr {
    let kind = format!("{:?}", error.kind());
    let message = format!("{kind} [{}]: {error}", error.code());
    let exc = if error.kind() == RuntimeErrorKind::Cancelled {
        Cancelled::new_err(message)
    } else {
        Trap::new_err(message)
    };
    Python::attach(|py| {
        let value = exc.value(py);
        let _ = value.setattr("kind", kind);
        let _ = value.setattr("code", error.code());
        let _ = value.setattr("location", error.location().map(|loc| format!("{loc:?}")));
    });
    exc
}

fn sdk(error: Error) -> PyErr {
    match error {
        Error::Execution(e) => fault(*e),
        Error::Reflection(e) => match *e {
            ReflectionAccessError::Fault(err) => fault(err),
            ReflectionAccessError::Unsupported => Unsupported::new_err(e.to_string()),
            other => BindError::new_err(other.to_string()),
        },
        _ if error.is_cancelled() => Cancelled::new_err(error.to_string()),
        Error::Bind(_) => BindError::new_err(error.to_string()),
        Error::UpdateConflict => UpdateConflict::new_err(error.to_string()),
        _ => KagariError::new_err(error.to_string()),
    }
}

#[pyclass(frozen, module = "kagari")]
#[derive(Default)]
struct Cancel(CancellationToken);

#[pymethods]
impl Cancel {
    #[new]
    fn new() -> Self {
        Self::default()
    }

    fn cancel(&self, py: Python<'_>) {
        py.detach(|| self.0.cancel());
    }

    #[getter]
    fn cancelled(&self) -> bool {
        self.0.check().is_err()
    }
}

fn token(cancel: Option<&Cancel>) -> CancellationToken {
    cancel.map(|c| c.0.clone()).unwrap_or_default()
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add(
        "features",
        (
            cfg!(feature = "source"),
            cfg!(feature = "jit"),
            cfg!(feature = "stdlib"),
            cfg!(feature = "cancellation"),
        ),
    )?;
    m.add("KagariError", py.get_type::<KagariError>())?;
    m.add("Trap", py.get_type::<Trap>())?;
    m.add("Cancelled", py.get_type::<Cancelled>())?;
    m.add("BindError", py.get_type::<BindError>())?;
    m.add("UpdateConflict", py.get_type::<UpdateConflict>())?;
    m.add("Unsupported", py.get_type::<Unsupported>())?;
    m.add("BusyError", py.get_type::<BusyError>())?;
    m.add_class::<Builder>()?;
    m.add_class::<Module>()?;
    m.add_class::<Cell>()?;
    m.add_class::<Descriptor>()?;
    m.add_class::<Lease>()?;
    m.add_class::<Cancel>()?;
    m.add_class::<Engine>()?;
    m.add_class::<Program>()?;
    m.add_class::<Actor>()?;
    Ok(())
}
