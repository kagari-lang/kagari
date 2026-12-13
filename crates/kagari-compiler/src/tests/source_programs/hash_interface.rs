use super::{checked, compilation, insert, stripped};
use crate::source::program::lower_program_with_demands;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::CompactTarget,
    verify::{VerifiedCompactProgram, VerifyError},
    word::Opcode,
};
use kagari_exec::{
    exec_types::{
        GeneratedEntry,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    ids::FunctionRef,
};
use kagari_source::source_database::SourceDatabase;
use kagari_stdlib::portable;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn concrete_composed_tuple_hash_executes_through_verified_boxes() {
    let cancel = CancellationToken::default();
    let mut db = SourceDatabase::default();
    let root = insert(
        &mut db,
        "root",
        include_str!(
            "../../../../kagari/tests/fixtures/language/default_methods/tuple_operations/concrete_composed_tuple_operations.kgr"
        ),
    );
    let source = checked(&db, root);
    let mir = lower_program_with_demands(&compilation(&source), &Default::default(), None).unwrap();
    let verified = stripped(&mir, &cancel);
    let program = verified.program();
    let has_opcode = |opcode| {
        (0..program.functions.len()).any(|index| {
            verified
                .instructions(FunctionRef::new(index))
                .unwrap()
                .iter()
                .any(|instruction| instruction.opcode == opcode)
        })
    };
    assert!(has_opcode(Opcode::MakeInterface) && has_opcode(Opcode::CallInterface));
    let (module, table, key) = program
        .modules
        .iter()
        .enumerate()
        .find_map(|(module, record)| {
            record
                .vtables
                .iter()
                .enumerate()
                .find_map(|(table, entry)| {
                    let InterfaceTableKey::Intrinsic(key) = &entry.application.key else {
                        return None;
                    };
                    (key.interface.declaration == Protocol::Hash.definition()
                        && matches!(key.receiver.kind(), TyKind::Tuple(_)))
                    .then_some((module, table, key))
                })
        })
        .expect("concrete tuple Hash bridge");
    let helper = program
        .functions
        .iter()
        .position(|body| {
            body.identity.module() == &key.module
                && matches!(body.identity.generated.as_deref(),
                Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                    protocol: Protocol::Hash, receiver, ..
                })) if receiver == &key.receiver)
        })
        .expect("selected concrete tuple Hash helper");
    let helper = FunctionRef::new(helper);
    let mut wrong_role = program.clone();
    // The helper has the same signature as the wrapper. Its executable role
    // still cannot substitute for the exact table/member identity.
    wrong_role.modules[module].vtables[table].targets[0] = CompactTarget::Function(helper);
    assert!(matches!(
        VerifiedCompactProgram::new(wrong_role, &cancel),
        Err(VerifyError::InvalidProduct(
            "compact intrinsic bridge target identity or role"
        ))
    ));
    let mut wrong_signature = program.clone();
    wrong_signature.functions[helper.index()].signature.params[0] = Ty::builtin(BuiltinType::I32);
    assert!(matches!(
        VerifiedCompactProgram::new(wrong_signature, &cancel),
        Err(VerifyError::InvalidProduct(
            "compact protocol helper exact signature or proof"
        ))
    ));
    let result = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine()
        .link(verified, &cancel)
        .unwrap()
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<i32>(), Some(42));
}

#[test]
fn boxed_tuple_hash_uses_the_selected_core_enum_variant() {
    let cancel = CancellationToken::default();
    let mut db = SourceDatabase::default();
    let root = insert(
        &mut db,
        "root",
        include_str!("../../../tests/fixtures/language_foundation/tuple-core-enum-hash.kgr"),
    );
    let source = checked(&db, root);
    let mir = lower_program_with_demands(&compilation(&source), &Default::default(), None).unwrap();
    let result = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine()
        .link(stripped(&mir, &cancel), &cancel)
        .unwrap()
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<i32>(), Some(42));
}
