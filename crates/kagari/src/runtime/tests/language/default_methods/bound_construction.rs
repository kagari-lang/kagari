//! Construction from trait bounds requires a valid capability and input.
use super::editable_artifact;
use crate::runtime::tests::language::library_namespaces::standard_session;
use kagari_bytecode::{
    instruction::{BytecodeInstruction, ConstructionTarget},
    program::verify_program,
    verifier::BytecodeVerificationError,
};
use kagari_exec::abi::representation::ValueType;
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn concrete_construction_rejects_a_different_input_slot() {
    let artifact = standard_session(Default::default())
        .compile_to_artifact(
            SourceFile::new(
                "bound-input.kgr",
                include_str!("../../../../../tests/fixtures/language/default_methods/bound_construction/concrete_bound_construction_input.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    let mut program = editable_artifact(artifact).program;
    let erase = program.modules[program.root.index()]
        .functions
        .iter_mut()
        .find(|function| {
            function
                .identity
                .as_ref()
                .is_some_and(|identity| identity.declaration.name() == Some("erase"))
        })
        .unwrap();
    assert_eq!(
        erase.identity.as_ref().unwrap().arguments,
        [Ty::builtin(BuiltinType::I32)]
    );
    let value = erase
        .instructions
        .iter_mut()
        .find_map(|instruction| match instruction {
            BytecodeInstruction::MakeInterface {
                value,
                target: ConstructionTarget::Declared { .. },
                ..
            } => Some(value),
            _ => None,
        })
        .unwrap();
    *value = erase.metadata.parameter_slots[1];
    let result = verify_program(&program, &Default::default());
    assert!(
        matches!(
            result,
            Err(BytecodeVerificationError::TypeMismatch {
                context: "interface receiver",
                expected: ValueType::I32,
                found: ValueType::Bool,
                ..
            })
        ),
        "forged closed-interface input: {result:?}"
    );
}
