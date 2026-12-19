//! Inspect a checked generic trait implementation without starting a runtime.

use kagari_bytecode::{
    artifact::CompactArtifact, program::CompactTarget, verify::VerifiedCompactProgram,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn main() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "applied_traits.kgr",
            include_str!("fixtures/applied_traits.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .expect("analysis snapshot");
    let checked = snapshot
        .check_program(root, &cancel)
        .expect("checked applied trait implementation");
    let input = CheckedCompilation::from_program(&checked, &cancel).expect("checked compilation");
    let ir = lower_program_with_demands(&input, &Default::default(), None).expect("verified IR");
    let emitted = compact_emit::emit(&ir, &cancel).expect("Compact code");
    let verified = VerifiedCompactProgram::new(emitted, &cancel).expect("verified bytecode");
    let artifact = CompactArtifact::from_verified(verified, &cancel).expect("artifact");
    let bytes = artifact.to_bytes(&cancel).expect("encoded artifact");
    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).expect("loadable artifact");
    let program = decoded.program().program();
    let owner = &program.modules[program.root.index()];
    let executable = owner
        .vtables
        .iter()
        .filter_map(|item| item.definition())
        .find(|item| item.view.arguments == [Ty::builtin(BuiltinType::I32)])
        .expect("selected closed implementation");
    let view = owner
        .interfaces
        .iter()
        .find(|view| view.interface == executable.view)
        .expect("closed view");
    assert_eq!(view.methods.len(), executable.targets.len());
    let [CompactTarget::Function(function)] = executable.targets.as_slice() else {
        panic!("one script implementation")
    };
    assert_eq!(
        program.functions[function.index()]
            .identity
            .declaration
            .name(),
        Some("get")
    );
    println!(
        "{} has {} verified method slot",
        view.interface.declaration.name().unwrap(),
        executable.targets.len()
    );
}
