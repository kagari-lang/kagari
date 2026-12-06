use crate::BytecodeArtifact;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::{
    instruction::{BytecodeInstruction, CallTarget},
    program::verify_program,
    verifier::BytecodeVerificationError,
};
use kagari_exec::exec_types::PublicItem;
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

const WITNESSES: &str = include_str!(
    "../../../../../tests/fixtures/language/callable_traits/concrete_constraint_witnesses.kgr"
);

fn witness_artifact() -> BytecodeArtifact {
    let artifact = standard_engine(Default::default())
        .compile_to_artifact(
            SourceFile::new("witnesses.kgr", WITNESSES),
            Default::default(),
        )
        .unwrap();
    verify_program(&artifact.program, &Default::default()).unwrap();
    artifact
}

#[test]
fn source_free_admission_rejects_method_generic_interface_even_in_unused_field() {
    let mut program = witness_artifact().program;
    let module = &mut program.modules[program.root.index()];
    let declaration = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "GenericInvoke", 0)
        .unwrap();
    let unused = module
        .public_items
        .iter_mut()
        .find_map(|item| match item {
            PublicItem::Type(ty) if ty.name == "Unused" => Some(ty),
            _ => None,
        })
        .unwrap();
    // A well-formed static trait declaration is not a permitted value type.
    // No construction or virtual call uses this field.
    let forbidden = Ty::interface(NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    });
    unused.fields[0].ty = forbidden.clone();
    let layout = module
        .structures
        .iter_mut()
        .find(|layout| layout.declaration.name() == Some("Unused"))
        .unwrap();
    layout.fields[0].ty = forbidden;
    let result = verify_program(&program, &Default::default());
    assert!(
        matches!(
            result,
            Err(BytecodeVerificationError::InvalidHostInterface(_))
        ),
        "unused method-generic interface field: {result:?}"
    );
}

#[derive(Clone, Copy, Debug)]
enum Forgery {
    Missing,
    Duplicate,
    Signature,
    Target,
    Owner,
}

#[test]
fn forged_constraint_operations_are_rejected_before_execution() {
    let artifact = witness_artifact();
    let root = &artifact.program.modules[artifact.program.root.index()];
    let wrong_target = root
        .functions
        .iter()
        .filter_map(|function| function.identity.as_ref())
        .find(|identity| identity.declaration.name() == Some("main"))
        .unwrap()
        .declaration
        .clone();
    let other_owner = artifact
        .program
        .modules
        .iter()
        .find(|module| module.identity != root.identity)
        .unwrap();
    let wrong_owner = DefinitionId::root(other_owner.identity.clone()).unwrap();
    for mutation in [
        Forgery::Missing,
        Forgery::Duplicate,
        Forgery::Signature,
        Forgery::Target,
        Forgery::Owner,
    ] {
        let mut program = artifact.program.clone();
        let contract = program.modules[program.root.index()]
            .functions
            .iter_mut()
            .flat_map(|function| &mut function.instructions)
            .find_map(|instruction| match instruction {
                BytecodeInstruction::Call {
                    callee: CallTarget::InterfaceMethod { contract, .. },
                    ..
                } if contract.interface.declaration.name() == Some("Invoke") => Some(contract),
                _ => None,
            })
            .unwrap();
        assert!(contract.arguments.is_empty());
        assert_eq!(contract.operations.len(), 1);
        let selected = &mut contract.operations[0];
        assert!(selected.instance.declaration.is_root());
        assert_eq!(selected.instance.module(), &root.identity);
        match mutation {
            Forgery::Missing => contract.operations.clear(),
            Forgery::Duplicate => contract.operations.push(contract.operations[0].clone()),
            Forgery::Signature => selected.signature.result = Ty::builtin(BuiltinType::Bool),
            Forgery::Target => selected.instance.declaration = wrong_target.clone(),
            Forgery::Owner => selected.instance.declaration = wrong_owner.clone(),
        }
        let result = verify_program(&program, &Default::default());
        assert!(
            matches!(
                result,
                Err(BytecodeVerificationError::InvalidHostInterface(_))
            ),
            "forged witness {mutation:?}: {result:?}"
        );
    }
}
