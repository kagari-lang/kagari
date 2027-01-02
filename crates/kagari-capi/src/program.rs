//! Shared installations, single-use updates and synchronous function bindings.
//! Status calls accept a null `out_err`; all other output slots are required.

use crate::{
    abi::{
        self, Failure, KAGARI_ERR_RELOAD_CONFLICT, KAGARI_ERR_UNSUPPORTED, KagariBytes,
        KagariCancel, KagariError, KagariSlice, KagariStatus, Result, bytes, free, guard, owned,
        read, required, run, slice, text,
    },
    value::{KAGARI_TYPE_ARRAY, KAGARI_VAL_CHAR, KAGARI_VAL_HOST_OBJ, KAGARI_VAL_UNIT, type_code},
};
use kagari::{
    Error, Func, Program, ValType,
    advanced::{
        BindError, MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
        PreparedUpdate,
    },
};
use std::collections::HashSet;

pub const KAGARI_CALL_SYNC: u32 = 0;
pub const KAGARI_CALL_ASYNC: u32 = 1;
pub const KAGARI_CALL_SCOPED: u32 = 2;

pub struct KagariSharedProgram(pub(crate) Program);

pub struct KagariPreparedUpdate(PreparedUpdate);

pub struct KagariFunc(pub(crate) Func, pub(crate) u32);

/// Package ID is opaque, not a path. Zero segments denotes its root module.
#[repr(C)]
pub struct KagariModuleIdentity {
    pub package_id: KagariSlice,
    pub segments: *const KagariSlice,
    pub segment_count: usize,
}

/// Use scalar tags, HOST_OBJ, CALLBACK or KAGARI_TYPE_* codes, never KAGARI_VAL_ROOT.
/// The struct carrier does not override the exact nominal type checked at invocation.
#[repr(C)]
pub struct KagariSignatureDesc {
    pub params: *const u32,
    pub param_count: usize,
    pub return_type: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_clone(
    program: *const KagariSharedProgram,
) -> *mut KagariSharedProgram {
    guard(|| {
        // SAFETY: A non-null program is borrowed for the duration of the clone.
        unsafe { program.as_ref() }
            .map(|program| owned(KagariSharedProgram(program.0.clone())))
            .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_free(program: *mut KagariSharedProgram) {
    // SAFETY: The caller transfers one owned program handle or null.
    guard(|| unsafe { free(program) });
}

/// The required output receives an owned digest, or null for an execution-only program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_patch_predecessor(
    program: *const KagariSharedProgram,
    out_predecessor: *mut *mut KagariBytes,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The output is exclusively writable and separate from the live program.
        let (out, program) = unsafe { (required(out_predecessor)?, read(program)?) };
        if let Some(digest) = program.0.patch_predecessor() {
            *out = owned(KagariBytes(digest.to_vec()));
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_reload_source(
    program: *const KagariSharedProgram,
    source: KagariSlice,
    cancel: *const KagariCancel,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        #[cfg(feature = "source")]
        {
            // SAFETY: The caller keeps the borrowed handles and source bytes live through reload.
            let (program, source, cancel) =
                unsafe { (read(program)?, text(source)?, abi::token(cancel)) };
            Ok(program.0.reload_source_with_cancel(source, &cancel)?)
        }
        #[cfg(not(feature = "source"))]
        {
            let _ = (program, source, cancel);
            Err(Failure::new(
                abi::KAGARI_ERR_UNSUPPORTED,
                "source support is disabled",
            ))
        }
    })
}

impl KagariModuleIdentity {
    unsafe fn decode(&self) -> Result<ModuleIdentity> {
        // Reject excessive counts before borrowing or allocating for the foreign array.
        if self.segment_count > MAX_IDENTITY_PATH_SEGMENTS {
            return Err(Failure::invalid("too many module path segments"));
        }
        // SAFETY: The caller retains the opaque package bytes and the segment descriptors.
        let (package, segments) = unsafe {
            (
                text(self.package_id)?,
                slice(self.segments, self.segment_count)?,
            )
        };
        let mut path = Vec::with_capacity(segments.len());
        let mut remaining = MAX_IDENTITY_PATH_BYTES;
        for &segment in segments {
            remaining = remaining
                .checked_sub(segment.len)
                .ok_or_else(|| Failure::invalid("module path too long"))?;
            // SAFETY: Each segment's backing bytes remain readable until preparation returns.
            path.push(unsafe { text(segment)? });
        }
        let owner = ModuleIdentity::new(package, path)
            .map_err(|error| Failure::invalid(error.to_string()))?;
        owner
            .validate_source()
            .map_err(|error| Failure::invalid(error.to_string()))?;
        Ok(owner)
    }
}

fn patch_failure(error: Error) -> Failure {
    if error.is_cancelled() {
        error.into()
    } else {
        Failure::new(KAGARI_ERR_RELOAD_CONFLICT, error.to_string())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_prepare_patch(
    program: *const KagariSharedProgram,
    patch: KagariSlice,
    writable_owners: *const KagariModuleIdentity,
    owner_count: usize,
    cancel: *const KagariCancel,
    out_draft: *mut *mut KagariPreparedUpdate,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The required output is exclusive; all borrowed input records live through preparation.
        let (out, program, patch, identities, cancel) = unsafe {
            (
                required(out_draft)?,
                read(program)?,
                bytes(patch)?,
                slice(writable_owners, owner_count)?,
                abi::token(cancel),
            )
        };
        let mut owners = HashSet::new();
        for identity in identities {
            cancel.check().map_err(Error::from)?;
            // SAFETY: The caller also retains the nested buffers of every identity.
            owners.insert(unsafe { identity.decode()? });
        }
        let draft = program
            .0
            .prepare_patch(patch, &owners, &cancel)
            .map_err(patch_failure)?;
        *out = owned(KagariPreparedUpdate(draft));
        Ok(())
    })
}

/// Consumes `draft` even if the program is null, foreign or stale, or publication is cancelled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_publish(
    program: *const KagariSharedProgram,
    draft: *mut KagariPreparedUpdate,
    cancel: *const KagariCancel,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        if draft.is_null() {
            return Err(Failure::invalid("null prepared update"));
        }
        // SAFETY: The caller transfers the unique allocation returned by prepare_patch.
        let draft = unsafe { Box::from_raw(draft) };
        // SAFETY: The caller keeps the program and optional token live through publication.
        let (program, cancel) = unsafe { (read(program)?, abi::token(cancel)) };
        program
            .0
            .publish_with_cancel(draft.0, &cancel)
            .map_err(patch_failure)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_prepared_update_free(draft: *mut KagariPreparedUpdate) {
    // SAFETY: The caller transfers an unpublished owned draft or null.
    guard(|| unsafe { free(draft) });
}

unsafe fn bind(
    program: *const KagariSharedProgram,
    path: KagariSlice,
    call_kind: u32,
    expected_sig: *const KagariSignatureDesc,
    out_func: *mut *mut KagariFunc,
    optional: bool,
) -> Result<()> {
    // SAFETY: The output is exclusive, and the caller retains the program, path and optional descriptor.
    let (out, program, path, signature) = unsafe {
        (
            required(out_func)?,
            read(program)?,
            text(path)?,
            expected_sig.as_ref(),
        )
    };
    match call_kind {
        KAGARI_CALL_SYNC | KAGARI_CALL_SCOPED => {}
        KAGARI_CALL_ASYNC => {
            return Err(Failure::new(
                KAGARI_ERR_UNSUPPORTED,
                "async bindings are not yet supported",
            ));
        }
        _ => return Err(Failure::invalid("unknown call kind")),
    }
    let expected = if let Some(signature) = signature {
        // SAFETY: The parameter code array stays readable for the same call as its descriptor.
        let params = unsafe { slice(signature.params, signature.param_count)? };
        // A missing optional export must not hide a malformed descriptor.
        if !params.iter().chain([&signature.return_type]).all(|&code| {
            matches!(
                code,
                KAGARI_VAL_UNIT..=KAGARI_VAL_CHAR | KAGARI_VAL_HOST_OBJ..=KAGARI_TYPE_ARRAY
            )
        }) {
            return Err(Failure::invalid("unknown signature type code"));
        }
        Some((params, signature.return_type))
    } else {
        None
    };
    let Some(func) = program.0.try_function(path)? else {
        return if optional {
            Ok(())
        } else {
            Err(Error::from(BindError::Missing).into())
        };
    };
    if let Some((params, result)) = expected
        && (result != type_code(func.return_type())
            || !func
                .params()
                .iter()
                .map(type_code)
                .eq(params.iter().copied()))
    {
        return Err(Error::from(BindError::Signature).into());
    }
    if call_kind == KAGARI_CALL_SCOPED && !matches!(func.params().first(), Some(ValType::Host(_))) {
        return Err(Error::from(BindError::Signature).into());
    }
    *out = owned(KagariFunc(func, call_kind));
    Ok(())
}

/// `out_func` is required. A null `expected_sig` requests dynamic binding.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_bind_func(
    program: *const KagariSharedProgram,
    path: KagariSlice,
    call_kind: u32,
    expected_sig: *const KagariSignatureDesc,
    out_func: *mut *mut KagariFunc,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    // SAFETY: Forward the caller's borrowed inputs and exclusive output for this call only.
    run(unsafe { abi::errors(out_err) }, || unsafe {
        bind(program, path, call_kind, expected_sig, out_func, false)
    })
}

/// Like `kagari_program_bind_func`, but an absent export succeeds with a null function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_try_bind_func(
    program: *const KagariSharedProgram,
    path: KagariSlice,
    call_kind: u32,
    expected_sig: *const KagariSignatureDesc,
    out_func: *mut *mut KagariFunc,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    // SAFETY: Forward the caller's borrowed inputs and exclusive output for this call only.
    run(unsafe { abi::errors(out_err) }, || unsafe {
        bind(program, path, call_kind, expected_sig, out_func, true)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_func_param_count(func: *const KagariFunc) -> usize {
    guard(|| {
        // SAFETY: A non-null function remains live through inspection.
        unsafe { func.as_ref() }.map_or(0, |func| func.0.params().len())
    })
}

/// Returns UINT32_MAX for a null function or an out-of-range index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_func_param_type(func: *const KagariFunc, index: usize) -> u32 {
    guard(|| {
        // SAFETY: A non-null function remains live through inspection.
        unsafe { func.as_ref() }
            .and_then(|func| func.0.params().get(index))
            .map_or(u32::MAX, type_code)
    })
}

/// Returns UINT32_MAX for a null function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_func_return_type(func: *const KagariFunc) -> u32 {
    guard(|| {
        // SAFETY: A non-null function remains live through inspection.
        unsafe { func.as_ref() }.map_or(u32::MAX, |func| type_code(func.0.return_type()))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_func_free(func: *mut KagariFunc) {
    // SAFETY: The caller transfers one owned function handle or null.
    guard(|| unsafe { free(func) });
}
