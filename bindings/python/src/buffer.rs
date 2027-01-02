//! The guard owns the mutex allocation, not a borrow of the Python wrapper.
//! It can be released on a different thread and pins the actor until the final
//! PyBuffer_Release (including consumers of an escaped view's .obj).
use std::{
    ffi::{CStr, c_int, c_void},
    ptr::{null_mut, with_exposed_provenance_mut},
    sync::Arc,
};

use kagari::{ArrayElement, Runtime, ValType, Value};
use parking_lot::Mutex;
use pyo3::{
    Bound, PyResult,
    exceptions::PyBufferError,
    ffi::{Py_buffer, PyBUF_FORMAT, PyBUF_ND, PyBUF_STRIDES, PyBUF_WRITABLE},
    pyclass, pymethods,
};

use crate::{
    actor::{Actor, Guard, open},
    fault,
};

struct Loan {
    _guard: Guard,
    data: usize,
    layout: Arc<[isize; 2]>,
    format: &'static CStr,
    exports: usize,
}

#[pyclass(frozen)]
pub(crate) struct Export {
    actor: Actor,
    root: Value,
    ty: ValType,
    writable: bool,
    loan: Mutex<Option<Loan>>,
}

impl Export {
    pub(crate) fn new(actor: Actor, root: Value, ty: ValType, writable: bool) -> Self {
        Self {
            actor,
            root,
            ty,
            writable,
            loan: Mutex::new(None),
        }
    }

    fn borrow<T: ArrayElement>(&self, rt: &mut Runtime) -> PyResult<(usize, usize)> {
        if self.writable {
            let slice = rt
                .borrow_dynamic_array_mut::<T>(&self.root)
                .map_err(fault)?;
            Ok((slice.as_mut_ptr().expose_provenance(), slice.len()))
        } else {
            let slice = rt.borrow_dynamic_array::<T>(&self.root).map_err(fault)?;
            Ok((slice.as_ptr().expose_provenance(), slice.len()))
        }
    }

    fn acquire(&self) -> PyResult<Loan> {
        let mut guard = self.actor.lock()?;
        let rt = open(&mut guard)?;
        macro_rules! numeric {
            ($scalar:ty, $format:expr) => {
                (self.borrow::<$scalar>(rt)?, size_of::<$scalar>(), $format)
            };
        }
        let ((data, count), size, format) = match self.ty {
            ValType::I8 => numeric!(i8, c"b"),
            ValType::I16 => numeric!(i16, c"h"),
            ValType::I32 => numeric!(i32, c"i"),
            ValType::I64 => numeric!(i64, c"q"),
            ValType::U8 => numeric!(u8, c"B"),
            ValType::U16 => numeric!(u16, c"H"),
            ValType::U32 => numeric!(u32, c"I"),
            ValType::U64 => numeric!(u64, c"Q"),
            ValType::F32 => numeric!(f32, c"f"),
            ValType::F64 => numeric!(f64, c"d"),
            _ => return Err(PyBufferError::new_err("expected fixed numeric array")),
        };
        // A Rust slice already fits in isize::MAX bytes; every supported T is nonzero-sized.
        Ok(Loan {
            _guard: guard,
            data,
            layout: Arc::new([count as isize, size as isize]),
            format,
            exports: 0,
        })
    }
}

#[pymethods]
impl Export {
    unsafe fn __getbuffer__(
        slf: Bound<'_, Self>,
        view: *mut Py_buffer,
        flags: c_int,
    ) -> PyResult<()> {
        let this = slf.get();
        if view.is_null() || (!this.writable && flags & PyBUF_WRITABLE != 0) {
            return Err(PyBufferError::new_err("invalid or writable buffer request"));
        }
        let mut state = this.loan.lock();
        if state.is_none() {
            *state = Some(this.acquire()?);
        }
        let loan = state.as_mut().expect("loan acquired");
        loan.exports = loan
            .exports
            .checked_add(1)
            .ok_or_else(|| PyBufferError::new_err("too many exports"))?;
        // SAFETY: CPython provides a writable Py_buffer. Its owned exporter
        // reference keeps the layout and actor guard alive. No Rust
        // access to the slice or actor is possible while exports remain.
        unsafe {
            view.write(Py_buffer {
                obj: slf.clone().into_ptr(),
                buf: with_exposed_provenance_mut::<c_void>(loan.data),
                len: loan.layout[0] * loan.layout[1],
                itemsize: loan.layout[1],
                readonly: (!this.writable).into(),
                ndim: 1,
                format: if flags & PyBUF_FORMAT != 0 {
                    loan.format.as_ptr().cast_mut()
                } else {
                    null_mut()
                },
                shape: if flags & PyBUF_ND != 0 {
                    loan.layout.as_ptr().cast_mut()
                } else {
                    null_mut()
                },
                strides: if flags & PyBUF_STRIDES == PyBUF_STRIDES {
                    loan.layout.as_ptr().add(1).cast_mut()
                } else {
                    null_mut()
                },
                suboffsets: null_mut(),
                internal: null_mut(),
            });
        }
        Ok(())
    }

    unsafe fn __releasebuffer__(&self, _view: *mut Py_buffer) {
        let mut state = self.loan.lock();
        if let Some(loan) = state.as_mut() {
            loan.exports -= 1;
            if loan.exports == 0 {
                state.take();
            }
        }
    }
}
