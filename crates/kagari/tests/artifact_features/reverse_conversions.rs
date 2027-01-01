//! Source-enabled runs emit then decode. The independent consumer only reads producer bytes.
#[cfg(feature = "stdlib")]
use kagari::engine::source::{SourceSession, export};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram, word::Operands};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{Engine, LinkError, NativeLinkFault};
#[cfg(feature = "stdlib")]
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::language::Protocol;
use std::sync::OnceLock;
#[cfg(not(feature = "stdlib"))]
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[cfg(feature = "stdlib")]
fn fixture_bytes() -> Vec<u8> {
    let source = include_str!(
        "../fixtures/language/conversion_traits/reverse-conversions-call-the-destination-implementation.kgr"
    );
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .analyze_source(SourceFile::new("reverse-conversions.kgr", source), &cancel)
        .and_then(|analysis| analysis.check(&cancel))
        .unwrap();
    export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap()
}

#[cfg(not(feature = "stdlib"))]
fn fixture_bytes() -> Vec<u8> {
    let path = env::var_os("KAGARI_CONVERSION_ARTIFACT").map_or_else(
        || {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/fixtures/reverse_conversions.kbc")
        },
        PathBuf::from,
    );
    fs::read(path).expect("emit reverse_conversions.kbc with regenerate_feature_artifact first")
}

fn artifact(cancel: &CancellationToken) -> CompactArtifact {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    CompactArtifact::from_bytes(BYTES.get_or_init(fixture_bytes), cancel).unwrap()
}

#[test]
fn decoded_reverse_conversions_execute_once_with_exact_payloads() {
    let cancel = CancellationToken::default();
    let artifact = artifact(&cancel);
    assert!(artifact.source_package().is_none());
    let (verified, _) = artifact.into_parts();
    // Application bytes do not supply an installation for their Native imports.
    let missing = Engine::default().link(artifact_program(&cancel), &cancel);
    assert!(matches!(
        missing,
        Err(LinkError::NativeImport {
            source: NativeLinkFault::Missing,
            ..
        })
    ));

    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let checked_scalars = program.bind::<(), i32>("checked_scalars").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    assert_eq!(
        actor
            .call_with_cancel(checked_scalars, (), &cancel)
            .unwrap(),
        42
    );
    #[cfg(feature = "stdlib")]
    println!(
        "KAGARI-COVERED reverse language/conversion_traits/reverse-conversions-call-the-destination-implementation.kgr"
    );
}

fn artifact_program(cancel: &CancellationToken) -> VerifiedCompactProgram {
    artifact(cancel).into_parts().0
}

fn callee(
    program: &VerifiedCompactProgram,
    caller: FunctionRef,
    owner: &ModuleIdentity,
    name: &str,
) -> FunctionRef {
    program
        .instructions(caller)
        .unwrap()
        .iter()
        .find_map(|op| {
            let Operands::CallDirect { target, .. } = op.operands else {
                return None;
            };
            let id = FunctionRef::new(target as usize);
            let key = &program.function(id)?.identity;
            (key.module() == owner && key.declaration.name() == Some(name)).then_some(id)
        })
        .unwrap_or_else(|| panic!("missing call from {caller:?} to {owner}::{name}"))
}

#[test]
fn reverse_calls_select_the_core_blanket_then_the_user_method() {
    let program = artifact_program(&Default::default());
    let executable = program.program();
    let root = &executable.modules[executable.root.index()].identity;
    for (caller, reverse, forward) in [
        ("convert", "into", "from"),
        ("attempt", "try_into", "try_from"),
    ] {
        let caller = callee(&program, executable.entry.unwrap(), root, caller);
        let blanket = callee(&program, caller, &Protocol::From.module(), reverse);
        callee(&program, blanket, root, forward);
    }
}
