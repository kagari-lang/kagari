use kagari::{ValType, Value};
use pyo3::{
    Bound, IntoPyObjectExt, Py, PyAny, PyResult, Python,
    exceptions::{PyOverflowError, PyTypeError},
    pyclass, pymethods,
    types::{PyAnyMethods, PyBool, PyFloat, PyInt, PyTuple, PyTupleMethods},
};

#[pyclass(frozen, from_py_object)]
#[derive(Clone)]
pub(crate) struct Descriptor(pub(crate) ValType);

#[pymethods]
impl Descriptor {
    #[new]
    fn new(name: &str) -> PyResult<Self> {
        Ok(Self(match name {
            "Unit" => ValType::Unit,
            "Bool" => ValType::Bool,
            "Char" => ValType::Char,
            "Str" => ValType::String,
            "I8" => ValType::I8,
            "I16" => ValType::I16,
            "I32" => ValType::I32,
            "I64" => ValType::I64,
            "U8" => ValType::U8,
            "U16" => ValType::U16,
            "U32" => ValType::U32,
            "U64" => ValType::U64,
            "F32" => ValType::F32,
            "F64" => ValType::F64,
            _ => return Err(PyTypeError::new_err("expected a built-in descriptor")),
        }))
    }

    #[staticmethod]
    fn callback(params: Vec<Self>, result: &Self) -> PyResult<Self> {
        ValType::callback(&types(&params), &result.0)
            .map(Self)
            .ok_or_else(|| PyTypeError::new_err("unsupported callback signature"))
    }
}

pub(crate) fn types(params: &[Descriptor]) -> Vec<ValType> {
    params.iter().map(|t| t.0.clone()).collect()
}

pub(crate) fn tag(ty: &ValType) -> String {
    match ty {
        ValType::Array(_) => "Root".into(),
        ValType::String => "Str".into(),
        ValType::Struct(_) => "Struct".into(),
        ValType::Host(_) => "Host".into(),
        ValType::Callback(_) => "Callback".into(),
        other => format!("{other:?}"),
    }
}

#[pyclass(frozen)]
pub(crate) struct Lease(pub(crate) Value);

#[pymethods]
impl Lease {
    #[getter]
    fn kind(&self) -> String {
        tag(&self.0.ty())
    }
}

pub(crate) fn args(params: &[ValType], values: &Bound<'_, PyTuple>) -> PyResult<Vec<Value>> {
    if values.len() != params.len() {
        return Err(PyTypeError::new_err(format!(
            "expected {} arguments, got {}",
            params.len(),
            values.len()
        )));
    }
    params
        .iter()
        .zip(values.iter())
        .map(|(ty, v)| input(ty, &v))
        .collect()
}

pub(crate) fn input(ty: &ValType, v: &Bound<'_, PyAny>) -> PyResult<Value> {
    let integer = v.is_instance_of::<PyInt>() && !v.is_instance_of::<PyBool>();
    let float = v.is_instance_of::<PyFloat>();
    Ok(match ty {
        ValType::Unit if v.is_none() => Value::Unit,
        ValType::Bool if v.is_instance_of::<PyBool>() => Value::Bool(v.extract()?),
        ValType::Char => Value::Char(v.extract()?),
        ValType::String => Value::String(v.extract()?),
        ValType::I8 if integer => Value::I8(v.extract()?),
        ValType::I16 if integer => Value::I16(v.extract()?),
        ValType::I32 if integer => Value::I32(v.extract()?),
        ValType::I64 if integer => Value::I64(v.extract()?),
        ValType::U8 if integer => Value::U8(v.extract()?),
        ValType::U16 if integer => Value::U16(v.extract()?),
        ValType::U32 if integer => Value::U32(v.extract()?),
        ValType::U64 if integer => Value::U64(v.extract()?),
        ValType::F32 if float => {
            let n: f64 = v.extract()?;
            let narrowed = n as f32;
            if n.is_finite() && !narrowed.is_finite() {
                return Err(PyOverflowError::new_err("F32 overflow"));
            }
            Value::F32(narrowed)
        }
        ValType::F64 if float => Value::F64(v.extract()?),
        ValType::Array(_) | ValType::Struct(_) | ValType::Host(_) | ValType::Callback(_) => {
            v.extract::<Py<Lease>>()?.get().0.clone()
        }
        _ => return Err(PyTypeError::new_err(format!("expected {}", tag(ty)))),
    })
}

pub(crate) fn output(py: Python<'_>, v: Value) -> PyResult<Py<PyAny>> {
    match v {
        Value::Unit => Ok(py.None()),
        Value::Bool(x) => x.into_py_any(py),
        Value::Char(x) => x.into_py_any(py),
        Value::String(x) => x.into_py_any(py),
        Value::I8(x) => x.into_py_any(py),
        Value::I16(x) => x.into_py_any(py),
        Value::I32(x) => x.into_py_any(py),
        Value::I64(x) => x.into_py_any(py),
        Value::U8(x) => x.into_py_any(py),
        Value::U16(x) => x.into_py_any(py),
        Value::U32(x) => x.into_py_any(py),
        Value::U64(x) => x.into_py_any(py),
        Value::F32(x) => x.into_py_any(py),
        Value::F64(x) => x.into_py_any(py),
        root => Lease(root).into_py_any(py),
    }
}
