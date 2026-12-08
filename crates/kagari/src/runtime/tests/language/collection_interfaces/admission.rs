use crate::{
    engine::source::LegacyArtifactOptions,
    runtime::tests::language::library_namespaces::standard_session, test_support::execution,
};
use kagari_bytecode::{
    instruction::BytecodeInstruction, program::verify_program, verifier::BytecodeVerificationError,
};
use kagari_mir::passes::OptLevel;
use kagari_source::source::SourceFile;
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty};

#[test]
fn iterable_parent_upcast_rejects_a_forged_item_binding() {
    let engine = standard_session(Default::default());
    let mut options = LegacyArtifactOptions::default();
    options.lowering.optimization.level = OptLevel::None;
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new(
                "iterable-parent-upcast.kgr",
                include_str!("../../../../../tests/fixtures/language/collection_interfaces/closed_iterable_view.kgr"),
            ),
            options,
        )
        .unwrap();
    verify_program(&artifact.program, &Default::default()).unwrap();
    let mut program = artifact.program.clone();
    // Discard the forged result so a return or call type cannot reject it first.
    let function = program.modules[program.root.index()]
        .functions
        .iter_mut()
        .find(|function| function.name == "discard_upcast")
        .unwrap();
    let (dst, target) = function
        .instructions
        .iter_mut()
        .find_map(|instruction| match instruction {
            BytecodeInstruction::UpcastInterface {
                dst,
                source,
                target,
                ..
            } if source.declaration.name() == Some("Source")
                && target.declaration == Protocol::Iterable.definition() =>
            {
                Some((*dst, target))
            }
            _ => None,
        })
        .expect("ordinary Source to Iterable<Item = i32> upcast");
    let original = Ty::interface(target.clone());
    let (_, item) = target
        .associated_types
        .iter_mut()
        .find(|(member, _)| member.name() == Some("Item"))
        .unwrap();
    assert_eq!(*item, Ty::builtin(BuiltinType::I32));
    *item = Ty::builtin(BuiltinType::I64);
    // Keep the destination's access fact consistent; only the parent binding is wrong.
    if let Some(expected) = function.metadata.semantic.slots.get_mut(&dst.index()) {
        assert_eq!(*expected, original);
        *expected = Ty::interface(target.clone());
    }
    let result = verify_program(&program, &Default::default());
    assert!(
        matches!(
            result,
            Err(BytecodeVerificationError::InvalidHostInterface(_))
        ),
        "expected the linked parent contract to reject the forged Item: {result:?}"
    );
    execution::assert_artifact_returns_i32(&engine, artifact, 42);
}
