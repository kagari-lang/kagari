mod composition;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_exec::declarations::NativeDeclaration;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};

use crate::{
    kernel::{
        api::{engine::registration::HostPackage, value::StringRoot},
        bundled::CompactProviders,
        vm::{Fault, Limits},
    },
    native::bundled::{Target, core_bindings},
};

const URI: &str = "compact-kernel-string-slice.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-string-slice.kgr");

#[test]
fn string_slice_traps_at_the_native_call_and_the_same_actor_can_run_again() {
    let cancel = CancellationToken::default();
    let (providers, _) = string_slice_providers();
    let (engine, ()) =
        HostPackage::install_with_providers(providers, &[], &cancel, |_| Ok(())).unwrap();
    let program = engine.link(compile_slice(&cancel), &cancel).unwrap();
    let slice = program
        .bind::<(u64, u64), StringRoot>("slice_bytes")
        .unwrap();
    let mut actor = program.runtime(Limits::default());

    let Err(error) = actor.call(slice, (2, 3), &cancel) else {
        panic!("a slice inside a UTF-8 scalar must trap");
    };
    assert!(matches!(
        error.fault,
        Fault::StringSliceOutOfBounds { start: 2, end: 3 }
    ));
    assert_eq!(
        error.fault.to_string(),
        "String slice 2..3 requires ordered byte offsets within bounds and on UTF-8 boundaries"
    );
    assert!(error.location.unwrap().origin.is_some());
    let valid = actor.call(slice, (1, 7), &cancel).unwrap();
    assert_eq!(actor.string(&valid).unwrap(), "é🙂");
}

fn string_slice_providers() -> (CompactProviders, &'static NativeDeclaration) {
    let (owner, entries) = core_bindings()
        .find(|(owner, _)| owner.package().as_str() == "kagari-alloc" && owner.path_eq(&["string"]))
        .unwrap();
    let binding = entries
        .into_iter()
        .find(|entry| matches!(&entry.target, Target::Method { header, method } if header == "impl String" && method == "slice"))
        .unwrap();
    let declaration = kagari_core_image::verified()
        .unwrap()
        .evidence
        .iter()
        .find(|entry| entry.identity == owner)
        .unwrap()
        .native_declarations
        .iter()
        .find(|native| native.declaration.name() == Some("slice"))
        .unwrap();
    let mut providers = CompactProviders::default();
    providers
        .install(declaration.clone(), binding.compact.unwrap())
        .unwrap();
    (providers, declaration)
}

fn compile_slice(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let source = Arc::new(SourceFile::new(URI, SOURCE));
    let root = source.id();
    let sources = include_foundation(SourceSnapshot::single_file(source), cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let draft = compact_emit::emit(&mir, cancel).unwrap();
    let verified = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let artifact = CompactArtifact::from_verified(verified, cancel).unwrap();
    let bytes = artifact.to_bytes(cancel).unwrap();
    let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    product
}
