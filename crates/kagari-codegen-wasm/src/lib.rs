//! Core Wasm producer for verified Compact images.
//! No Runtime pointers or machine-code entry points cross this boundary.
pub mod abi;
mod bank;
mod control;
mod emit;
mod function;
mod memory;
mod structure;

use function::Lower;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        FrameExposure, check_cancel,
        graph::{Binding, Graph, OptConfig},
        physical::call::Schedule,
    },
    diagnostic::{BackendCompileError as Error, BackendDiagnostic, BackendDiagnosticKind},
};
use kagari_exec::{jit::JitBody, layout::TargetLayout};
use wasm_encoder::{
    CodeSection, ExportKind, ExportSection, FunctionSection, Module, TypeSection, ValType,
};

fn invalid(message: &str) -> Error {
    Error {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InvalidInput,
            message: message.into(),
        }],
    }
}

/// A missing export leaves that wire body to the interpreter before entry.
pub struct Image {
    pub bytes: Vec<u8>,
    pub entries: Vec<Option<String>>,
}

/// Compile a single static installation projected for WASM32. The caller
/// must retain its bindings for the entire instance lifetime.
pub fn emit_static(input: &[Option<JitBody>], cancel: &CancellationToken) -> Result<Image, Error> {
    compile(input, cancel, false, Binding::Current, MODULE)
}

/// Emit independently callable fixed frames. Every inter-body edge
/// consults Runtime, including calls to other compiled bodies.
pub fn emit_banked(input: &[Option<JitBody>], cancel: &CancellationToken) -> Result<Image, Error> {
    compile(input, cancel, false, Binding::Rebindable, MODULE)
}

// Core engine limits apply to each output module, never to the number
// of declarations in a Compact product. Each export needs two functions
// and just one additional type, so the function count binds first.
#[derive(Clone, Copy)]
struct Limits {
    functions: u32,
    bytes: usize,
}

const MODULE: Limits = Limits {
    functions: 1_000_000,
    bytes: 1 << 30,
};

fn compile(
    input: &[Option<JitBody>],
    cancel: &CancellationToken,
    dispatcher: bool,
    binding: Binding,
    limits: Limits,
) -> Result<Image, Error> {
    check_cancel(cancel)?;
    // Rebindable entries always own fixed frames, even for leaves.
    let banked = binding == Binding::Rebindable;
    // Analyze the unexpanded projection. No installation-specific rewrites
    // or packed inline origins are admitted.
    let graph = Graph::new(
        input,
        OptConfig {
            target: TargetLayout::WASM32,
            inline_depth: 0,
            ..Default::default()
        },
        cancel,
    )?;
    let schedule = Schedule::derive(&graph, cancel)?;
    let mut types = TypeSection::new();
    let imports = abi::imports(&mut types, banked);
    let adapter = types.len();
    types.ty().function([ValType::I32; 3], [ValType::I32]);
    let mut functions = FunctionSection::new();
    let mut exports = ExportSection::new();
    let mut code = CodeSection::new();
    let mut entries = vec![None; input.len()];
    let mut cores = vec![None; input.len()];
    // Bound the header, fixed imports, common signatures and the five
    // section headers (including their vector lengths).
    let mut remaining = limits.bytes.saturating_sub(512);
    let bodies = graph.bodies();
    for index in schedule.order {
        check_cancel(cancel)?;
        let id = abi::LEAVES + u32::from(banked) + functions.len();
        if id + 2 > limits.functions {
            break;
        }
        let Some(body) = &bodies[index] else { continue };
        let plan = &schedule.functions[index];
        if !banked
            && (body.banked()
                || plan.frame == FrameExposure::DuringCall
                || plan.calls.iter().any(|edge| cores[edge.target].is_none()))
        {
            continue;
        }
        let facts = graph
            .analysis(index)
            .ok_or_else(|| invalid("missing scalar analysis"))?;
        let lowered = Lower::build(body, facts, bodies, &cores, dispatcher, banked, cancel);
        let (core, signature) = match lowered {
            Ok(output) => output,
            Err(error) if error.is_unsupported() => continue,
            Err(error) => return Err(error),
        };
        let entry = abi::adapter(id, body)?;
        let name = format!("entry_{index}");
        // In addition to the names, parameter bytes and bodies, reserve
        // five bytes per u32 length/index and the fixed type/export tags.
        // Admit both halves before publishing a callable core to parents.
        let bytes = 64 + name.len() + signature.len() + core.byte_len() + entry.byte_len();
        let Some(rest) = remaining.checked_sub(bytes) else {
            continue;
        };
        remaining = rest;
        functions.function(types.len());
        types.ty().function(signature, [ValType::I64; 2]);
        code.function(&core);
        cores[index] = Some(id);
        exports.export(&name, ExportKind::Func, id + 1);
        functions.function(adapter);
        code.function(&entry);
        entries[index] = Some(name);
    }
    check_cancel(cancel)?;
    let mut module = Module::new();
    module
        .section(&types)
        .section(&imports)
        .section(&functions)
        .section(&exports)
        .section(&code);
    Ok(Image {
        bytes: module.finish(),
        entries,
    })
}

#[cfg(test)]
mod tests;
