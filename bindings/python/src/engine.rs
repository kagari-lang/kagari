#[cfg(not(all(feature = "source", feature = "jit", feature = "stdlib")))]
use crate::Unsupported;
#[cfg(feature = "source")]
use std::path::PathBuf;
use std::{collections::HashSet, mem};

#[cfg(feature = "jit")]
use kagari::JitMode;
use kagari::{
    ArtifactInput, Engine as SdkEngine, EngineBuilder, Func, ModuleBuilder, Program as SdkProgram,
    RuntimeLimits, ValType,
    advanced::{ConversionLimits, ModuleIdentity, PreparedUpdate},
};
use pyo3::{
    Py, PyAny, PyResult, Python,
    exceptions::{PyRuntimeError, PyValueError},
    pyclass, pymethods,
};

use crate::{
    BindError, Cancel,
    actor::Actor,
    host::{HostType, Module},
    sdk, token,
    values::{Descriptor, tag},
};

type Limits = (
    Option<usize>,
    Option<usize>,
    Option<usize>,
    Option<usize>,
    Option<usize>,
);

#[pyclass]
#[derive(Default)]
pub(crate) struct Builder(Vec<ModuleBuilder>);

impl Builder {
    fn configure(
        jit: &str,
        stdlib: bool,
        patches: bool,
        overflow: bool,
        limits: Limits,
    ) -> PyResult<EngineBuilder> {
        let mut builder = SdkEngine::builder();
        let (stack, heap, depth, nodes, strings) = limits;
        let rt = RuntimeLimits::default();
        let cv = ConversionLimits::default();
        builder = builder
            .with_runtime_limits(RuntimeLimits {
                max_stack_bytes: stack.unwrap_or(rt.max_stack_bytes),
                max_heap_bytes: heap.unwrap_or(rt.max_heap_bytes),
            })
            .with_conversion_limits(ConversionLimits {
                max_depth: depth.unwrap_or(cv.max_depth),
                max_nodes: nodes.unwrap_or(cv.max_nodes),
                max_string_bytes: strings.unwrap_or(cv.max_string_bytes),
            });
        if patches {
            builder = builder.require_patch_support();
        }
        #[cfg(feature = "source")]
        {
            builder = builder.with_overflow_checks(overflow);
        }
        #[cfg(not(feature = "source"))]
        if !overflow {
            return Err(Unsupported::new_err("source disabled"));
        }
        match jit {
            "off" => (),
            #[cfg(feature = "jit")]
            "eager" => builder = builder.with_jit(JitMode::Eager),
            #[cfg(feature = "jit")]
            "tiered" => builder = builder.with_jit(JitMode::Tiered),
            #[cfg(not(feature = "jit"))]
            "eager" | "tiered" => return Err(Unsupported::new_err("jit disabled")),
            _ => return Err(PyValueError::new_err("expected off, tiered or eager")),
        }
        if stdlib {
            #[cfg(feature = "stdlib")]
            {
                builder = builder.with_stdlib();
            }
            #[cfg(not(feature = "stdlib"))]
            return Err(Unsupported::new_err("stdlib disabled"));
        }
        Ok(builder)
    }
}

#[pymethods]
impl Builder {
    #[new]
    fn new() -> Self {
        Self::default()
    }

    fn add(&mut self, module: &mut Module) -> PyResult<()> {
        self.0.push(module.take()?);
        Ok(())
    }

    fn build(
        &mut self,
        py: Python<'_>,
        options: (&str, bool, bool, bool),
        limits: Limits,
        cancel: Option<&Cancel>,
    ) -> PyResult<Engine> {
        let modules = mem::take(&mut self.0);
        py.detach(move || {
            let (jit, stdlib, patches, overflow) = options;
            let mut builder = Self::configure(jit, stdlib, patches, overflow, limits)?;
            for m in modules {
                builder = builder.add_module(m.build().map_err(sdk)?).map_err(sdk)?;
            }
            builder
                .build_with_cancel(&token(cancel))
                .map(Engine)
                .map_err(sdk)
        })
    }
}

#[pyclass(frozen)]
pub(crate) struct Engine(SdkEngine);

#[pymethods]
impl Engine {
    fn load(
        &self,
        py: Python<'_>,
        data: &[u8],
        deps: Vec<Vec<u8>>,
        cancel: Option<&Cancel>,
    ) -> PyResult<Program> {
        py.detach(|| {
            let deps: Vec<_> = deps.iter().map(Vec::as_slice).collect();
            self.0.load_with_cancel(
                ArtifactInput::bytes(data).with_dependencies(&deps),
                &token(cancel),
            )
        })
        .map(Program)
        .map_err(sdk)
    }

    #[cfg(feature = "source")]
    fn compile_source(
        &self,
        py: Python<'_>,
        text: &str,
        cancel: Option<&Cancel>,
    ) -> PyResult<Program> {
        py.detach(|| self.0.compile_with_cancel(text, &token(cancel)))
            .map(Program)
            .map_err(sdk)
    }

    #[cfg(feature = "source")]
    fn compile_file(
        &self,
        py: Python<'_>,
        file: PathBuf,
        cancel: Option<&Cancel>,
    ) -> PyResult<Program> {
        py.detach(|| self.0.compile_file_with_cancel(file, &token(cancel)))
            .map(Program)
            .map_err(sdk)
    }

    #[cfg(feature = "source")]
    fn export_declarations(&self, py: Python<'_>, dir: PathBuf) -> PyResult<()> {
        py.detach(|| self.0.export_declarations(dir)).map_err(sdk)
    }

    #[cfg(feature = "source")]
    fn export_bytes(
        &self,
        py: Python<'_>,
        text: &str,
        cancel: Option<&Cancel>,
    ) -> PyResult<Vec<u8>> {
        py.detach(|| self.0.export_bytes_with_cancel(text, &token(cancel)))
            .map_err(sdk)
    }
}

#[pyclass(frozen)]
pub(crate) struct Program(SdkProgram);

#[pyclass]
struct Draft(Option<PreparedUpdate>);

#[pyclass(frozen)]
pub(crate) struct Function(pub(crate) Func);

#[pymethods]
impl Function {
    #[getter]
    fn params(&self) -> Vec<String> {
        self.0.params().iter().map(tag).collect()
    }

    #[getter]
    fn result(&self) -> String {
        tag(self.0.return_type())
    }

    #[getter]
    fn is_async(&self) -> bool {
        self.0.is_async()
    }

    fn check(&self, params: Vec<Option<Descriptor>>, result: Option<&Descriptor>) -> PyResult<()> {
        let actual = self.0.params();
        if actual.len() != params.len() {
            return Err(BindError::new_err("parameter count mismatch"));
        }
        let types: Vec<_> = params
            .into_iter()
            .zip(actual)
            .map(|(t, a)| t.map_or_else(|| a.clone(), |d| d.0))
            .collect();
        self.0
            .check_signature(&types, result.map_or(self.0.return_type(), |d| &d.0))
            .map_err(|e| BindError::new_err(e.to_string()))
    }
}

#[pymethods]
impl Program {
    fn lookup(&self, path: &str, asynchronous: bool, optional: bool) -> PyResult<Option<Function>> {
        match (asynchronous, optional) {
            (false, false) => self.0.function(path).map(Some),
            (true, false) => self.0.async_function(path).map(Some),
            (false, true) => self.0.try_function(path),
            (true, true) => self.0.try_async_function(path),
        }
        .map(|v| v.map(Function))
        .map_err(sdk)
    }

    fn struct_type(&self, path: &str) -> PyResult<Descriptor> {
        self.0
            .public_type(path, &[])
            .map(|t| Descriptor(ValType::Struct(t.ty)))
            .map_err(|e| BindError::new_err(e.to_string()))
    }

    fn host_type(&self, path: &str) -> PyResult<HostType> {
        self.0.dynamic_host_type(path).map(HostType).map_err(sdk)
    }

    fn actor(&self, py: Python<'_>, fixed: bool, data: Py<PyAny>) -> Actor {
        Actor::new(py.detach(|| {
            if fixed {
                self.0.fixed_actor_with_data(data)
            } else {
                self.0.actor_with_data(data)
            }
        }))
    }

    fn predecessor(&self) -> Option<Vec<u8>> {
        self.0.patch_predecessor().map(|v| v.to_vec())
    }

    fn prepare(
        &self,
        py: Python<'_>,
        data: &[u8],
        owners: Vec<(String, Vec<String>)>,
        cancel: Option<&Cancel>,
    ) -> PyResult<Draft> {
        let modules = owners
            .into_iter()
            .map(|(p, s)| ModuleIdentity::new(p, s))
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        py.detach(|| self.0.prepare_patch(data, &modules, &token(cancel)))
            .map(|d| Draft(Some(d)))
            .map_err(sdk)
    }

    fn publish(&self, py: Python<'_>, draft: &mut Draft, cancel: Option<&Cancel>) -> PyResult<()> {
        let draft = draft
            .0
            .take()
            .ok_or_else(|| PyRuntimeError::new_err("draft consumed"))?;
        py.detach(|| self.0.publish_with_cancel(draft, &token(cancel)))
            .map_err(sdk)
    }

    #[cfg(feature = "source")]
    fn reload_source(&self, py: Python<'_>, text: &str, cancel: Option<&Cancel>) -> PyResult<()> {
        py.detach(|| self.0.reload_source_with_cancel(text, &token(cancel)))
            .map_err(sdk)
    }
}
