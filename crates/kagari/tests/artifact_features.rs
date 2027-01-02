//! The same portable artifact is consumed with source, native, or neither feature.

#[cfg(feature = "source")]
#[path = "support/patch.rs"]
mod patch;

use crate::try_carrier::Method;
use kagari::{Engine as SdkEngine, Error, ValType, Value, engine::core_engine};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_runtime::compact::{Engine, LinkError, NativeLinkFault, RuntimeLimits};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{assert_matches, fs, path::Path, sync::OnceLock};

#[cfg(feature = "source")]
#[path = "artifact_features/fixture_source.rs"]
mod fixture_source;

#[cfg(feature = "source")]
#[path = "artifact_features/native_results.rs"]
mod native_results;

#[cfg(all(feature = "source", feature = "native"))]
#[path = "artifact_features/host_interfaces.rs"]
mod host_interfaces;

#[path = "artifact_features/try_bindings.rs"]
mod try_bindings;
#[path = "support/try_carrier.rs"]
mod try_carrier;

#[path = "artifact_features/async_tasks.rs"]
mod async_tasks;
#[path = "../../kagari-bytecode/tests/support/chapter_14.rs"]
mod chapter_14;
#[cfg(any(feature = "stdlib", not(feature = "source")))]
#[path = "artifact_features/reverse_conversions.rs"]
mod reverse_conversions;

fn artifact_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let path = workspace.join("target/fixtures/feature_artifact.kbc");
        fs::read(path).expect("run scripts/check_features.py --emit-mixed to create the artifact")
    })
}

fn artifact(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let artifact = CompactArtifact::from_bytes(artifact_bytes(), cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.into_parts().0
}

fn execute_chapter_14(engine: &Engine, cancel: &CancellationToken) {
    let mut bytes = chapter_14::standalone();
    for expected in [42, 43] {
        if expected == 43 {
            bytes[0x9a] = 0x2b;
            for (i, octet) in bytes[0x59..0x79].iter_mut().enumerate() {
                let digest = "cbb1b7bf42452de70c2b227795a6eab834c2bee95ee68b341691193fb8c7ccad";
                *octet = u8::from_str_radix(&digest[2 * i..2 * i + 2], 16).unwrap();
            }
        }
        let read = || {
            CompactArtifact::from_bytes(&bytes, cancel)
                .unwrap()
                .into_parts()
                .0
        };
        let shared = engine.link(read(), cancel).unwrap().into_shared();
        assert_eq!(shared.patch_predecessor(), None);
        let mut actor = shared.runtime(RuntimeLimits::default());
        assert_eq!(
            actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
            Some(expected)
        );
        assert!(matches!(
            shared.patch_base().directory(),
            Err(LinkError::MissingReloadContract)
        ));
        assert_eq!(
            actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
            Some(expected)
        );
    }
}

#[test]
fn dynamic_registration_validates_descriptors_without_source() -> kagari::Result<()> {
    SdkEngine::builder()
        .module("app", |module| {
            let invalid = ValType::Struct(Ty::builtin(BuiltinType::I32));
            for (params, result) in [(vec![invalid.clone()], ValType::Unit), (vec![], invalid)] {
                assert!(matches!(
                    module.dynamic_func("echo", &params, result, |_, _| unreachable!()),
                    Err(Error::Configuration(_))
                ));
            }
            assert!(matches!(
                module.dynamic_func("bad::name", &[], ValType::Unit, |_, _| Ok(Value::Unit)),
                Err(Error::Configuration(_))
            ));
            module.dynamic_func("echo", &[ValType::String], ValType::String, |_, args| {
                let [Value::StringRoot(root)] = args else {
                    unreachable!()
                };
                Ok(Value::StringRoot(root.clone()))
            })?;
            assert!(matches!(
                module.func("echo", || ()),
                Err(Error::Configuration(_))
            ));
            Ok(())
        })?
        .build()?;
    Ok(())
}

#[test]
fn chapter_14_bytes_execute_without_a_reload_contract() {
    let cancel = CancellationToken::default();
    let engine = core_engine(&cancel).unwrap();
    execute_chapter_14(&engine, &cancel);
    let engine = SdkEngine::builder()
        .require_patch_support()
        .build()
        .unwrap();
    assert!(
        matches!(engine.load_bytes(&chapter_14::standalone()), Err(Error::Link(e)) if matches!(*e, LinkError::MissingReloadContract))
    );
}

#[test]
fn source_free_try_carriers_execute_with_selected_residual_calls() {
    let cancel = CancellationToken::default();
    let decoded = artifact(&cancel);
    let program = decoded.program();
    let imports = &program.modules[program.root.index()].native_imports;
    for expected in try_carrier::provider().native_declarations {
        let import = imports
            .iter()
            .find(|import| import.instance.declaration == expected.declaration)
            .unwrap_or_else(|| panic!("missing propagation call {:?}", expected.declaration));
        assert_eq!(
            import.signature.result,
            expected.function.signature.return_type
        );
        assert!(import.instance.arguments.is_empty());
    }
    let engine = try_bindings::engine(&cancel);
    let program = engine.link(decoded, &cancel).unwrap();
    let entry = program
        .bind::<(), i32>("native_propagation_values")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        ..RuntimeLimits::default()
    });
    for _ in 0..if cfg!(miri) { 1 } else { 16 } {
        assert_eq!(actor.call_with_cancel(entry, (), &cancel).unwrap(), 42);
    }
}

#[test]
fn decoded_carrier_rejects_an_exact_native_adapter_mismatch_before_execution() {
    let cancel = CancellationToken::default();
    let engine = try_bindings::engine_with_wrong_residual(&cancel);
    let error = engine
        .link(artifact(&cancel), &cancel)
        .err()
        .expect("the installed i32 carrier cannot satisfy the decoded String contract");
    assert_eq!(
        error,
        LinkError::NativeImport {
            declaration: Method::StringResidual.id(),
            source: NativeLinkFault::Mismatch,
        }
    );
}

#[test]
fn compact_verification_rejects_a_corrupted_native_import_before_link() {
    let cancel = CancellationToken::default();
    let mut program = artifact(&cancel).into_parts().program;
    let branch = Method::PayloadBranch.id();
    let import = program.modules[program.root.index()]
        .native_imports
        .iter_mut()
        .find(|import| import.instance.declaration == branch)
        .unwrap();
    import.signature.result = Ty::builtin(BuiltinType::Bool);
    assert_matches!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "native call result does not match signature",
            ..
        }
    );
}

#[cfg(feature = "source")]
#[test]
fn portable_fixture_matches_source_emission() {
    let generated = fixture_source::emit(
        include_str!("fixtures/feature_artifact.kgr"),
        &CancellationToken::default(),
    );
    assert_eq!(generated, artifact_bytes());
}
