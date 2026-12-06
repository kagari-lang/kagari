use crate::{
    runtime::tests::language::library_namespaces::standard_session, test_support::execution,
};
use kagari_bytecode::{instruction::BytecodeInstruction, program::verify_program};
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn iterator_view_adaptation_rejects_forged_output_types() {
    let engine = standard_session(Default::default());
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new(
                "iterator-view-proof.kgr",
                include_str!("../../../../../tests/fixtures/language/collection_interfaces/closed_iterable_view.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    verify_program(&artifact.program, &Default::default()).unwrap();
    for wrong_result in [false, true] {
        let mut program = artifact.program.clone();
        let target = program.modules[program.root.index()]
            .functions
            .iter_mut()
            .flat_map(|function| &mut function.instructions)
            .find_map(|instruction| match instruction {
                BytecodeInstruction::UpcastInterface { source, target, .. }
                    if source.declaration == target.declaration && source != target =>
                {
                    Some(target)
                }
                _ => None,
            })
            .expect("checked iterator-result adaptation");
        let result = target
            .associated_types
            .values_mut()
            .find(|value| matches!(value.kind(), TyKind::Trait(_)))
            .expect("erased iterator result");
        if wrong_result {
            *result = Ty::builtin(BuiltinType::I32);
        } else {
            let TyKind::Trait(mut iterator) = result.kind().clone() else {
                unreachable!()
            };
            let item = iterator.associated_types.values_mut().next().unwrap();
            assert_eq!(*item, Ty::builtin(BuiltinType::I32));
            *item = Ty::builtin(BuiltinType::I64);
            *result = Ty::interface(iterator);
        }
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "forged iterator output (wrong result category: {wrong_result})"
        );
    }
    execution::assert_artifact_returns_i32(&engine, artifact, 42);
}
