use super::{function_id, mir_with_level};
use crate::bytecode::compact_emit::emit;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    program::CompactTarget,
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::Operands,
};
use kagari_mir::passes::OptLevel;
use kagari_runtime::native::bundled::CompactProviders;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

const SOURCE: &str = include_str!("../../../../../tests/fixtures/compact-interface-reboxing.kgr");

#[test]
fn foreign_boxed_receivers_share_the_supplier_table_and_keep_inner_dispatch() {
    let cancel = CancellationToken::default();
    let product = emit(&mir_with_level(SOURCE, OptLevel::None), &cancel).unwrap();
    let bytes = wire::encode(&product, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let program = verified.program();
    let inspect = &verified
        .function(function_id(program, "inspect"))
        .unwrap()
        .identity;
    let [_, (owner, index, targets)] = ["erase", "convert"].map(|name| {
        let body = function_id(program, name);
        let owner = verified.owner_module(body).unwrap().index();
        let (receiver, table) = verified
            .instructions(body)
            .unwrap()
            .iter()
            .find_map(|op| match op.operands {
                Operands::MakeInterface {
                    receiver, table, ..
                } => Some((receiver, table)),
                _ => None,
            })
            .unwrap();
        let receiver_ty = verified.function(body).unwrap().refs[receiver as usize].semantic_type();
        assert!(
            matches!(receiver_ty.kind(), TyKind::Trait(view) if view.declaration.name() == Some("Read"))
        );
        let (supplied, declaration) = verified.interface_vtable(body, table).unwrap();
        let local = &program.modules[owner].vtables[table as usize];
        assert!(local.targets.is_empty());
        assert_eq!(local.application, supplied.application);
        assert_eq!(supplied.application.key, declaration.key);
        assert_eq!(supplied.application.key.module(), inspect.module());
        assert_ne!(
            supplied.application.key.module(),
            &program.modules[owner].identity
        );
        assert!(supplied.targets.iter().any(|target| matches!(target,
            CompactTarget::Function(target) if &verified.function(*target).unwrap().identity == inspect
        )));
        (owner, table as usize, supplied.targets.clone())
    });
    let mut forged = program.clone();
    forged.modules[owner].vtables[index].targets = targets;
    assert_eq!(
        VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("foreign compact interface table supplies targets"),
    );
    let mut missing = program.clone();
    missing.modules[owner].vtables[index].application.arguments[0] = Ty::builtin(BuiltinType::I64);
    assert_eq!(
        VerifiedCompactProgram::new(missing, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("missing supplier compact interface table"),
    );

    CompactProviders::default()
        .run_units([(verified, "check")], &cancel)
        .unwrap();
}
