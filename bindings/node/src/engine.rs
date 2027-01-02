use std::{collections::HashSet, result::Result as RustResult};

#[cfg(feature = "jit")]
use kagari::JitMode;
use kagari::{
    ArtifactInput, Engine, Func, ModuleBuilder, Program, RuntimeLimits,
    advanced::{CancellationToken, ConversionLimits, ModuleIdentity, PreparedUpdate},
};
use napi::{
    Result,
    bindgen_prelude::{External, ExternalRef, Uint8Array},
};
use napi_derive::napi;

use crate::{
    error, sdk,
    values::{Spec, tag},
};

#[napi(object, object_to_js = false)]
pub struct Config {
    pub jit: String,
    pub std: String,
    pub require_patch_support: bool,
    pub overflow_checks: bool,
    pub max_stack_bytes: Option<f64>,
    pub max_heap_bytes: Option<f64>,
    pub max_depth: Option<f64>,
    pub max_nodes: Option<f64>,
    pub max_string_bytes: Option<f64>,
}

fn limit(n: Option<f64>, default: usize) -> Result<usize> {
    match n {
        None => Ok(default),
        Some(n)
            if n.fract() == 0.0
                && n >= 0.0
                && n <= usize::MAX as f64
                && n <= (1u64 << 53) as f64 - 1.0 =>
        {
            Ok(n as usize)
        }
        _ => Err(error("expected non-negative safe integer limit")),
    }
}

#[napi(catch_unwind)]
fn build(
    options: Config,
    modules: Vec<ExternalRef<Option<ModuleBuilder>>>,
    cancel: &External<CancellationToken>,
) -> Result<External<Engine>> {
    let rt = RuntimeLimits::default();
    let cv = ConversionLimits::default();
    let mut builder = Engine::builder()
        .with_runtime_limits(RuntimeLimits {
            max_stack_bytes: limit(options.max_stack_bytes, rt.max_stack_bytes)?,
            max_heap_bytes: limit(options.max_heap_bytes, rt.max_heap_bytes)?,
        })
        .with_conversion_limits(ConversionLimits {
            max_depth: limit(options.max_depth, cv.max_depth)?,
            max_nodes: limit(options.max_nodes, cv.max_nodes)?,
            max_string_bytes: limit(options.max_string_bytes, cv.max_string_bytes)?,
        });
    if options.require_patch_support {
        builder = builder.require_patch_support();
    }
    #[cfg(feature = "source")]
    {
        builder = builder.with_overflow_checks(options.overflow_checks);
    }
    #[cfg(not(feature = "source"))]
    if !options.overflow_checks {
        return Err(error("Unsupported:source disabled"));
    }
    match options.jit.as_str() {
        "off" => (),
        #[cfg(feature = "jit")]
        "eager" => builder = builder.with_jit(JitMode::Eager),
        #[cfg(feature = "jit")]
        "tiered" => builder = builder.with_jit(JitMode::Tiered),
        #[cfg(not(feature = "jit"))]
        "tiered" | "eager" => return Err(error("Unsupported:jit disabled")),
        _ => return Err(error("invalid jit option")),
    }
    match options.std.as_str() {
        "none" => (),
        #[cfg(feature = "stdlib")]
        "all" => builder = builder.with_stdlib(),
        #[cfg(not(feature = "stdlib"))]
        "all" => return Err(error("Unsupported:stdlib disabled")),
        _ => return Err(error("invalid std option")),
    }
    for mut m in modules {
        let module = m
            .take()
            .ok_or_else(|| error("module consumed"))?
            .build()
            .map_err(sdk)?;
        builder = builder.add_module(module).map_err(sdk)?;
    }
    builder
        .build_with_cancel(cancel)
        .map(External::new)
        .map_err(sdk)
}

#[napi(catch_unwind)]
fn load(
    engine: &External<Engine>,
    bytes: Uint8Array,
    companions: Vec<Uint8Array>,
    cancel: &External<CancellationToken>,
) -> Result<External<Program>> {
    let deps: Vec<&[u8]> = companions.iter().map(AsRef::as_ref).collect();
    engine
        .load_with_cancel(
            ArtifactInput::bytes(&bytes).with_dependencies(&deps),
            cancel,
        )
        .map(External::new)
        .map_err(sdk)
}

#[cfg(feature = "source")]
#[napi(catch_unwind)]
fn compile(
    engine: &External<Engine>,
    text: String,
    file: bool,
    cancel: &External<CancellationToken>,
) -> Result<External<Program>> {
    if file {
        engine.compile_file_with_cancel(text, cancel)
    } else {
        engine.compile_with_cancel(&text, cancel)
    }
    .map(External::new)
    .map_err(sdk)
}

#[cfg(feature = "source")]
#[napi(catch_unwind)]
fn export_declarations(engine: &External<Engine>, dir: String) -> Result<()> {
    engine.export_declarations(dir).map_err(sdk)
}

#[cfg(feature = "source")]
#[napi(catch_unwind)]
fn export_bytes(
    engine: &External<Engine>,
    text: String,
    cancel: &External<CancellationToken>,
) -> Result<Uint8Array> {
    engine
        .export_bytes_with_cancel(&text, cancel)
        .map(Into::into)
        .map_err(sdk)
}

#[cfg(feature = "source")]
#[napi(catch_unwind)]
fn reload(
    program: &External<Program>,
    text: String,
    cancel: &External<CancellationToken>,
) -> Result<()> {
    program
        .reload_source_with_cancel(&text, cancel)
        .map_err(sdk)
}

#[napi(catch_unwind)]
fn predecessor(program: &External<Program>) -> Option<Uint8Array> {
    program.patch_predecessor().map(|v| v.to_vec().into())
}

#[napi(object, object_to_js = false)]
pub struct Owner {
    pub package_id: String,
    pub segments: Vec<String>,
}

#[napi(catch_unwind)]
fn prepare(
    program: &External<Program>,
    bytes: Uint8Array,
    owners: Vec<Owner>,
    cancel: &External<CancellationToken>,
) -> Result<External<Option<PreparedUpdate>>> {
    let modules = owners
        .into_iter()
        .map(|owner| ModuleIdentity::new(owner.package_id, owner.segments))
        .collect::<RustResult<HashSet<_>, _>>()
        .map_err(|e| error(e.to_string()))?;
    program
        .prepare_patch(&bytes, &modules, cancel)
        .map(|v| External::new(Some(v)))
        .map_err(sdk)
}

#[napi(catch_unwind)]
fn publish(
    program: &External<Program>,
    draft: &mut External<Option<PreparedUpdate>>,
    cancel: &External<CancellationToken>,
) -> Result<()> {
    program
        .publish_with_cancel(draft.take().ok_or_else(|| error("draft consumed"))?, cancel)
        .map_err(sdk)
}

#[napi(object, object_from_js = false)]
pub struct Binding {
    pub func: External<Func>,
    pub params: Vec<String>,
    pub ret: String,
}

#[napi(object, object_to_js = false)]
pub struct Signature {
    pub params: Vec<Spec>,
    pub ret: Spec,
}

#[napi(catch_unwind)]
fn lookup(
    p: &External<Program>,
    path: String,
    asynchronous: bool,
    optional: bool,
    signature: Option<Signature>,
) -> Result<Option<Binding>> {
    let Some(func) = match (asynchronous, optional) {
        (false, false) => p.function(&path).map(Some),
        (true, false) => p.async_function(&path).map(Some),
        (false, true) => p.try_function(&path),
        (true, true) => p.try_async_function(&path),
    }
    .map_err(sdk)?
    else {
        return Ok(None);
    };
    if let Some(s) = signature {
        if s.params.len() != func.params().len() {
            return Err(error("Bind:parameter count mismatch"));
        }
        let params = s
            .params
            .iter()
            .zip(func.params())
            .map(|(spec, ty)| spec.resolve(p, ty))
            .collect::<Result<Vec<_>>>()?;
        let ret = s.ret.resolve(p, func.return_type())?;
        func.check_signature(&params, &ret)
            .map_err(|e| error(format!("Bind:{e}")))?;
    }
    Ok(Some(Binding {
        params: func.params().iter().map(tag).collect(),
        ret: tag(func.return_type()),
        func: External::new(func),
    }))
}
