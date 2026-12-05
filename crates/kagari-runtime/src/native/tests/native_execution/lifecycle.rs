//! Exact-version ownership and bounded R13 retention controls.
use super::*;
use crate::module::retention::RetentionOrigin;
use kagari_common::identity::definition::DefinitionId;
use kagari_contract::declarations::{TypeDeclaration, TypeDef, TypeDefKind};

#[cfg(feature = "execution-diagnostics")]
mod probes;

pub(super) fn program_with_record(name: &str) -> BytecodeProgram {
    let mut raw = program();
    let root = DefinitionId::root(raw.modules[0].identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Struct, name, 0).unwrap();
    raw.modules[0].private_types.push(TypeDeclaration {
        declaration: declaration.clone(),
        definition: TypeDef {
            name: name.into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    });
    raw.modules[0].structures.push(StructLayout {
        declaration,
        arguments: vec![],
        fields: vec![],
    });
    raw
}

#[test]
fn shared_code_survives_its_preparer_and_each_independent_installation() {
    let source = VerifiedProgram::new(program_with_record("Record"), &Default::default()).unwrap();
    let source_id = source.modules()[0].structures[0].declaration.clone();
    let original = source
        .modules()
        .iter()
        .map(Arc::downgrade)
        .collect::<Vec<_>>();
    let mut first = runtime();
    let a_program = first.load_verified_program("a", source.clone()).unwrap();
    let a = first.select_program(&a_program).unwrap();
    let a_id = a.bytecode.structures[0].declaration.clone();
    assert_eq!(source_id, a_id);
    assert!(source.same_version(a.verified_program()));
    let intermediate = a
        .verified_program()
        .modules()
        .iter()
        .map(Arc::downgrade)
        .collect::<Vec<_>>();
    drop(source);
    assert!(original.iter().all(|weak| weak.upgrade().is_some()));
    let mut second = runtime();
    let b_program = second
        .load_verified_program("b", a.verified_program().clone())
        .unwrap();
    let b = second.select_program(&b_program).unwrap();
    let b_id = b.bytecode.structures[0].declaration.clone();
    assert_eq!(a_id, b_id);
    assert!(Arc::ptr_eq(&a.bytecode, &b.bytecode));
    assert!(a.verified_program().same_version(b.verified_program()));
    drop((a, first));
    assert!(intermediate.iter().all(|weak| weak.upgrade().is_some()));
    assert!(original.iter().all(|weak| weak.upgrade().is_some()));
    // SAFETY: the fixture implements the verified two-instruction Unit function.
    let installed = unsafe {
        second.install_native_function(
            &b,
            product(execute, Arc::default()),
            RetentionOrigin::Current,
        )
    }
    .unwrap();
    assert_unit(&mut second, &installed);
    drop((installed, b, second));
    assert!(original.iter().all(|weak| weak.upgrade().is_none()));
}
