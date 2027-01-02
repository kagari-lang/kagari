//! Validate the final bytes and the complete link surface before either
//! instance exists. A digest alone does not convey import authority.
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, native_bundle::BodyIdentity};
use std::collections::BTreeSet;
use wasmparser::{Parser, Payload, Validator, WasmFeatures};
use wasmtime::{
    Engine, ExternType, Module, RefType, Result,
    ValType::{self, F32, F64, I32, I64},
    bail, ensure,
};

pub(crate) const HELPERS: [&str; 4] = [
    "kagari_hash_scalar",
    "kagari_f32_rem",
    "kagari_f64_rem",
    "kagari_transfer",
];

fn checked(engine: &Engine, bytes: &[u8], guest: bool) -> Result<Module> {
    let mut build = None;
    let mut policy = None;
    for item in Parser::new(0).parse_all(bytes) {
        match item? {
            Payload::StartSection { .. } => bail!("start function forbidden"),
            Payload::DataSection(_)
            | Payload::ElementSection(_)
            | Payload::MemorySection(_)
            | Payload::TableSection(_)
                if !guest =>
            {
                bail!("child owns segments or storage")
            }
            Payload::CustomSection(s) if guest && s.name() == "kagari.build" => {
                ensure!(
                    build.replace(s.data()).is_none(),
                    "duplicate guest build contract"
                );
            }
            Payload::CustomSection(s) if guest && s.name() == "kagari.abi" => {
                ensure!(policy.replace(s.data()).is_none(), "duplicate guest ABI");
            }
            _ => {}
        }
    }
    if guest {
        ensure!(
            build == Some(crate::BUILD_CONTRACT.as_bytes()),
            "guest build contract mismatch"
        );
        ensure!(
            policy == Some([1, EXECUTION_CANCELLATION as u8].as_slice()),
            "guest ABI or cancellation mismatch"
        );
    }
    Validator::new_with_features(WasmFeatures::WASM2 - WasmFeatures::SIMD).validate_all(bytes)?;
    Module::from_binary(engine, bytes)
}

fn signature(ty: ExternType, args: &[ValType], result: &[ValType]) -> Result<()> {
    let ExternType::Func(f) = ty else {
        bail!("expected function")
    };
    let matches = |actual: Vec<ValType>, expected: &[ValType]| {
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(a, b)| a.matches(b) && b.matches(a))
    };
    ensure!(
        matches(f.params().collect(), args) && matches(f.results().collect(), result),
        "wrong function signature"
    );
    Ok(())
}

fn helper(name: &str, ty: ExternType) -> Result<()> {
    match name {
        "kagari_hash_scalar" => signature(ty, &[I64, I64], &[I64]),
        "kagari_f32_rem" => signature(ty, &[F32, F32], &[F32]),
        "kagari_f64_rem" => signature(ty, &[F64, F64], &[F64]),
        "kagari_transfer" | "kagari_interpret" => signature(ty, &[I32, I32, I32], &[I32]),
        _ => bail!("unauthorized helper {name}"),
    }
}

fn memory(ty: ExternType, runtime: bool) -> Result<()> {
    let ExternType::Memory(m) = ty else {
        bail!("expected memory")
    };
    ensure!(
        !m.is_64()
            && !m.is_shared()
            && m.page_size_log2() == 16
            && m.maximum().is_none()
            && if runtime {
                m.minimum() >= 1
            } else {
                m.minimum() == 1
            },
        "invalid memory contract"
    );
    Ok(())
}

pub(crate) fn child(engine: &Engine, bytes: &[u8], bodies: &[BodyIdentity]) -> Result<Module> {
    let module = checked(engine, bytes, false)?;
    let mut names = BTreeSet::from(HELPERS);
    names.extend(["memory", "dispatch"]);
    for import in module.imports() {
        let name = import.name();
        ensure!(
            import.module() == "kagari" && names.remove(name),
            "unauthorized child import {name}"
        );
        match name {
            "memory" => memory(import.ty(), false)?,
            "dispatch" => {
                let ExternType::Table(t) = import.ty() else {
                    bail!("expected table")
                };
                ensure!(
                    !t.is_64()
                        && t.minimum() == 0
                        && t.maximum().is_none()
                        && t.element().matches(&RefType::FUNCREF)
                        && RefType::FUNCREF.matches(t.element()),
                    "invalid table contract"
                );
            }
            _ => helper(name, import.ty())?,
        }
    }
    ensure!(names.is_empty(), "missing child imports");
    let mut exports: BTreeSet<_> = bodies
        .iter()
        .map(|b| format!("entry_{}", b.function))
        .collect();
    for export in module.exports() {
        ensure!(
            exports.remove(export.name()),
            "unauthorized child export {}",
            export.name()
        );
        signature(export.ty(), &[I32, I32, I32], &[I32])?;
    }
    ensure!(exports.is_empty(), "missing child entries");
    Ok(module)
}

pub(crate) fn guest(engine: &Engine, bytes: &[u8]) -> Result<Module> {
    let module = checked(engine, bytes, true)?;
    let mut imports = BTreeSet::from(["select", "enter"]);
    for item in module.imports() {
        ensure!(
            item.module() == "driver" && imports.remove(item.name()),
            "unauthorized guest import"
        );
        if item.name() == "enter" {
            signature(item.ty(), &[I32, I32, I32, I32], &[I32])?;
        } else {
            signature(item.ty(), &[I32], &[I32])?;
        }
    }
    ensure!(imports.is_empty(), "missing guest import");
    let mut names = BTreeSet::from(HELPERS);
    names.extend([
        "memory",
        "kagari_interpret",
        "kagari_main",
        "kagari_counts",
        "kagari_load",
        "kagari_upload",
        "kagari_run",
        "kagari_cancel",
    ]);
    for export in module.exports() {
        let name = export.name();
        ensure!(names.remove(name), "unauthorized guest export {name}");
        let ty = export.ty();
        match name {
            "memory" => memory(ty, true)?,
            "kagari_main" | "kagari_counts" => signature(ty, &[], &[I64])?,
            "kagari_cancel" => signature(ty, &[], &[])?,
            "kagari_load" | "kagari_upload" => signature(ty, &[I32], &[I32])?,
            "kagari_run" => signature(ty, &[I32], &[I64])?,
            _ => helper(name, ty)?,
        }
    }
    ensure!(names.is_empty(), "missing guest export");
    Ok(module)
}
