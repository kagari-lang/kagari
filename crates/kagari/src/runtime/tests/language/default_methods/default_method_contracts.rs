//! Concrete tuple protocol contracts carried by source-free artifacts.
use super::{editable_artifact, standard_session};
use crate::test_support::execution;
use kagari_bytecode::program::verify_program;
use kagari_source::source::SourceFile;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn composed_tuple_operations_execute_without_source() {
    let engine = standard_session(Default::default());
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new(
                "composed-tuple.kgr",
                include_str!("../../../../../tests/fixtures/language/default_methods/tuple_operations/concrete_composed_tuple_operations.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    let artifact = editable_artifact(artifact);
    for forge_receiver in [true, false] {
        let mut program = artifact.program.clone();
        let semantic = program.modules[program.root.index()]
            .functions
            .iter_mut()
            .map(|function| &mut function.metadata.semantic)
            .find(|semantic| {
                semantic.protocol_adapter.as_ref().is_some_and(|adapter| {
                    matches!(adapter.receiver.kind(), TyKind::Tuple(_))
                        && Protocol::from_definition(&adapter.interface.declaration)
                            == Some(Protocol::Hash)
                })
            })
            .expect("concrete tuple Hash helper");
        let scalar = Ty::builtin(BuiltinType::I32);
        if forge_receiver {
            semantic.protocol_adapter.as_mut().unwrap().receiver = scalar;
        } else {
            assert!(semantic.params.insert(0, scalar).is_some());
        }
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "tuple Hash forgery (receiver: {forge_receiver})"
        );
    }
    execution::assert_artifact_returns_i32(&engine, artifact, 42);
}
