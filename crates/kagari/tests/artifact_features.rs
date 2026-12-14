//! The same portable artifact is consumed with source, native, or neither feature.

use crate::try_carrier::Method;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_runtime::compact::{LinkError, NativeLinkFault, RuntimeLimits};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{fs, path::Path, sync::OnceLock};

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
        assert_eq!(import.binding, expected.declaration);
        assert!(import.instance.arguments.is_empty());
    }
    let engine = try_bindings::engine(&cancel);
    let program = engine.link(decoded, &cancel).unwrap();
    let entry = program
        .bind::<(), i32>("native_propagation_values")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 64,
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
    let import = program
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.native_imports)
        .find(|import| import.instance.declaration == branch)
        .unwrap();
    import.signature.result = Ty::builtin(BuiltinType::Bool);
    assert!(matches!(
        VerifiedCompactProgram::new(program, &cancel),
        Err(VerifyError::InvalidProduct(
            "native import differs from declaration"
        ))
    ));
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
