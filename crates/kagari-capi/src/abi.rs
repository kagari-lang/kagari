//! Shared caller-memory checks, panic containment and owned diagnostics.

use kagari::{Error, ExecutionError, RuntimeErrorKind, advanced::CancellationToken};
use std::{
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, result,
    slice::from_raw_parts,
    str,
};

pub type KagariStatus = u32;
pub const KAGARI_CAPI_ABI_VERSION: u32 = 1;
pub const KAGARI_CAP_SOURCE: u32 = 1;
pub const KAGARI_CAP_JIT: u32 = 2;
pub const KAGARI_CAP_STDLIB: u32 = 4;
pub const KAGARI_CAP_CANCELLATION: u32 = 8;
pub const KAGARI_OK: u32 = 0;
pub const KAGARI_ERR_INVALID_ARGUMENT: u32 = 1;
pub const KAGARI_ERR_INVALID_STATE: u32 = 2;
pub const KAGARI_ERR_CONFIG: u32 = 3;
pub const KAGARI_ERR_COMPILE: u32 = 4;
pub const KAGARI_ERR_VERIFY: u32 = 5;
pub const KAGARI_ERR_LINK: u32 = 6;
pub const KAGARI_ERR_BIND: u32 = 7;
pub const KAGARI_ERR_RELOAD_CONFLICT: u32 = 8;
pub const KAGARI_ERR_RUNTIME_FAULT: u32 = 9;
pub const KAGARI_ERR_CANCELLED: u32 = 10;
pub const KAGARI_ERR_HOST_CALLBACK: u32 = 11;
pub const KAGARI_ERR_UNSUPPORTED: u32 = 12;
pub const KAGARI_ERR_PANIC: u32 = 255;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KagariSlice {
    pub ptr: *const u8,
    pub len: usize,
}

impl KagariSlice {
    pub(crate) fn borrowed(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

pub struct KagariBytes(pub(crate) Vec<u8>);

pub struct KagariCancel(pub(crate) CancellationToken);

#[derive(Debug)]
pub struct KagariError {
    status: KagariStatus,
    message: String,
    code: &'static str,
    location: String,
    stage: String,
}

pub(crate) type Failure = KagariError;
pub(crate) type Result<T> = result::Result<T, Failure>;

impl KagariError {
    pub(crate) fn new(status: KagariStatus, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            code: "",
            location: String::new(),
            stage: String::new(),
        }
    }

    pub(crate) fn into_message(self) -> String {
        self.message
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(KAGARI_ERR_INVALID_ARGUMENT, message)
    }
}

impl From<ExecutionError> for KagariError {
    fn from(error: ExecutionError) -> Self {
        let status = match error.kind() {
            RuntimeErrorKind::Cancelled => KAGARI_ERR_CANCELLED,
            RuntimeErrorKind::StaleHandle | RuntimeErrorKind::InvalidHandle => {
                KAGARI_ERR_INVALID_STATE
            }
            RuntimeErrorKind::ArgumentCountMismatch { .. }
            | RuntimeErrorKind::ArgumentTypeMismatch { .. } => KAGARI_ERR_INVALID_ARGUMENT,
            RuntimeErrorKind::UnsupportedExecution => KAGARI_ERR_UNSUPPORTED,
            RuntimeErrorKind::HostCallFailure => KAGARI_ERR_HOST_CALLBACK,
            _ => KAGARI_ERR_RUNTIME_FAULT,
        };
        let mut record = Self::new(status, error.to_string());
        record.code = error.code();
        if let Some(site) = error.location() {
            record.location = format!(
                "image {} epoch {} body {} word {}",
                site.image_id(),
                site.epoch(),
                site.body_index(),
                site.word_pc()
            );
        }
        if let Some(stage) = error.conversion_stage() {
            record.stage = format!("{stage:?}");
        }
        record
    }
}

impl From<Error> for KagariError {
    fn from(error: Error) -> Self {
        let status = match error {
            Error::Execution(error) => return (*error).into(),
            _ if error.is_cancelled() => KAGARI_ERR_CANCELLED,
            Error::Bind(_) => KAGARI_ERR_BIND,
            Error::Artifact(_) => KAGARI_ERR_VERIFY,
            Error::Link(_) => KAGARI_ERR_LINK,
            Error::MissingCompilationContext => KAGARI_ERR_INVALID_STATE,
            Error::UpdateConflict => KAGARI_ERR_RELOAD_CONFLICT,
            Error::Preparation(_) | Error::Io(_) => KAGARI_ERR_COMPILE,
            _ => KAGARI_ERR_CONFIG,
        };
        #[cfg(feature = "source")]
        if let Some(report) = error.diagnostics() {
            return Self::new(status, report.to_string());
        }
        Self::new(status, error.to_string())
    }
}

pub(crate) fn owned<T>(value: T) -> *mut T {
    Box::into_raw(Box::new(value))
}

pub(crate) unsafe fn free<T>(p: *mut T) {
    if !p.is_null() {
        // SAFETY: the unique handle from owned() is surrendered exactly once.
        drop(unsafe { Box::from_raw(p) });
    }
}

pub(crate) unsafe fn read<'a, T>(p: *const T) -> Result<&'a T> {
    // SAFETY: non-null inputs are live and immutable throughout the ABI call.
    unsafe { p.as_ref() }.ok_or_else(|| Failure::invalid("null input"))
}

pub(crate) unsafe fn required<'a, T: Default>(out: *mut T) -> Result<&'a mut T> {
    if out.is_null() {
        return Err(Failure::invalid("null output"));
    }
    // SAFETY: initialize before forming a reference to caller-owned output storage.
    unsafe {
        out.write(T::default());
        Ok(&mut *out)
    }
}

pub(crate) unsafe fn slice<'a, T>(p: *const T, count: usize) -> Result<&'a [T]> {
    if count == 0 {
        return Ok(&[]);
    }
    if p.is_null()
        || !p.is_aligned()
        || count
            .checked_mul(size_of::<T>())
            .is_none_or(|n| n > isize::MAX as usize)
    {
        return Err(Failure::invalid("invalid pointer or slice length"));
    }
    // SAFETY: caller supplies one readable allocation for the validated extent.
    Ok(unsafe { from_raw_parts(p, count) })
}

pub(crate) unsafe fn bytes<'a>(s: KagariSlice) -> Result<&'a [u8]> {
    // SAFETY: the input buffer is borrowed only through this operation.
    unsafe { slice(s.ptr, s.len) }
}

pub(crate) unsafe fn text<'a>(s: KagariSlice) -> Result<&'a str> {
    // SAFETY: same borrowed input contract as bytes.
    str::from_utf8(unsafe { bytes(s)? }).map_err(|_| Failure::invalid("invalid UTF-8"))
}

pub(crate) unsafe fn token(cancel: *const KagariCancel) -> CancellationToken {
    // SAFETY: caller retains the optional handle until the clone completes.
    unsafe { cancel.as_ref() }
        .map(|c| c.0.clone())
        .unwrap_or_default()
}

fn caught<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f))
        .map_err(|payload| {
            // A user-defined panic payload can itself panic in Drop.
            if !payload.is::<String>() && !payload.is::<&str>() {
                mem::forget(payload);
            }
        })
        .ok()
}

pub(crate) fn guard<T: Default>(f: impl FnOnce() -> T) -> T {
    caught(f).unwrap_or_default()
}

pub(crate) unsafe fn errors<'a>(out: *mut *mut KagariError) -> Option<&'a mut *mut KagariError> {
    if out.is_null() {
        return None;
    }
    // SAFETY: out_err is optional, exclusive and writable, not necessarily initialized.
    unsafe {
        out.write(ptr::null_mut());
        Some(&mut *out)
    }
}

pub(crate) fn run(
    out: Option<&mut *mut KagariError>,
    f: impl FnOnce() -> Result<()>,
) -> KagariStatus {
    let error = match caught(f) {
        Some(Ok(())) => return KAGARI_OK,
        Some(Err(error)) => error,
        None => Failure::new(KAGARI_ERR_PANIC, "Rust panic during Kagari operation"),
    };
    let status = error.status;
    if let Some(out) = out {
        *out = owned(error);
    }
    status
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_abi_version() -> u32 {
    guard(|| KAGARI_CAPI_ABI_VERSION)
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_capabilities() -> u32 {
    guard(|| {
        let mut caps = 0;
        if cfg!(feature = "source") {
            caps |= KAGARI_CAP_SOURCE;
        }
        if cfg!(all(feature = "jit", not(target_family = "wasm"))) {
            caps |= KAGARI_CAP_JIT;
        }
        if cfg!(feature = "stdlib") {
            caps |= KAGARI_CAP_STDLIB;
        }
        if cfg!(feature = "cancellation") {
            caps |= KAGARI_CAP_CANCELLATION;
        }
        caps
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_bytes_slice(bytes: *const KagariBytes) -> KagariSlice {
    guard(|| {
        unsafe { bytes.as_ref() }
            .map(|b| KagariSlice::borrowed(&b.0))
            .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_bytes_free(bytes: *mut KagariBytes) {
    guard(|| unsafe { free(bytes) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_free(err: *mut KagariError) {
    guard(|| unsafe { free(err) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_kind(err: *const KagariError) -> u32 {
    guard(|| unsafe { err.as_ref() }.map_or(0, |e| e.status))
}

unsafe fn field(err: *const KagariError, get: impl FnOnce(&KagariError) -> &str) -> KagariSlice {
    // SAFETY: returned slice borrows the immutable error handle until its destruction.
    guard(|| {
        unsafe { err.as_ref() }
            .map(|e| KagariSlice::borrowed(get(e).as_bytes()))
            .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_message(err: *const KagariError) -> KagariSlice {
    unsafe { field(err, |e| &e.message) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_code(err: *const KagariError) -> KagariSlice {
    unsafe { field(err, |e| e.code) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_location(err: *const KagariError) -> KagariSlice {
    unsafe { field(err, |e| &e.location) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_conversion_stage(err: *const KagariError) -> KagariSlice {
    unsafe { field(err, |e| &e.stage) }
}

/// Synchronous execution errors carry a fault location, not a captured stack.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_error_backtrace(err: *const KagariError) -> KagariSlice {
    unsafe { field(err, |_| "") }
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_cancel_new() -> *mut KagariCancel {
    guard(|| owned(KagariCancel(CancellationToken::default())))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_cancel_clone(cancel: *const KagariCancel) -> *mut KagariCancel {
    guard(|| {
        unsafe { cancel.as_ref() }
            .map(|c| owned(KagariCancel(c.0.clone())))
            .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_cancel_trigger(cancel: *const KagariCancel) {
    guard(|| {
        if let Some(c) = unsafe { cancel.as_ref() } {
            c.0.cancel()
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_cancel_is_cancelled(cancel: *const KagariCancel) -> bool {
    guard(|| unsafe { cancel.as_ref() }.is_some_and(|c| c.0.check().is_err()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_cancel_free(cancel: *mut KagariCancel) {
    guard(|| unsafe { free(cancel) });
}
