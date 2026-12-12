use super::{ContractError, verify_native_call};
use crate::{
    abi::representation::ValueType, declarations::reference::ReferenceAccess,
    exec_types::ConcreteFunctionIdentity, native_import::NativeImport,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn import(parameter: Ty) -> NativeImport {
    let root = DefinitionId::root(ModuleIdentity::single_file("native_call.kgr")).unwrap();
    let declaration = root.child(DefinitionKind::Function, "call", 0).unwrap();
    NativeImport {
        receiver_access: None,
        result_adapter: None,

        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: declaration.clone(),
            arguments: vec![],
        },
        binding: declaration,
        signature: Signature {
            params: vec![parameter],
            result: Ty::builtin(BuiltinType::Unit),
        },
        requirements: vec![],
        callables: vec![],
    }
}

#[test]
fn native_receiver_loan_requires_an_owned_native_operand() {
    let root = DefinitionId::root(ModuleIdentity::single_file("native_call.kgr")).unwrap();
    let nominal = |kind| NominalTy {
        declaration: root.child(kind, "Payload", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let mut call = import(Ty::native_object(nominal(DefinitionKind::NativeType)));
    call.receiver_access = Some(ReferenceAccess::Mutable);
    assert_eq!(
        verify_native_call(ValueType::Unit, &call, &[ValueType::HeapObject]),
        Ok(())
    );
    assert_eq!(
        verify_native_call(ValueType::Unit, &call, &[ValueType::HostHandle]),
        Err(ContractError::TypeMismatch {
            context: "native call argument",
            expected: ValueType::HeapObject,
            found: ValueType::HostHandle,
        }),
    );
    call.signature.params[0] = Ty::structure(nominal(DefinitionKind::Struct));
    assert!(call.structurally_valid());
    assert_eq!(
        verify_native_call(ValueType::Unit, &call, &[ValueType::HeapObject]),
        Err(ContractError::InvalidOperation {
            reason: "native receiver loan requires runtime-owned native storage",
        }),
    );
}

#[test]
fn native_manual_host_argument_uses_its_declared_representation() {
    let root = DefinitionId::root(ModuleIdentity::single_file("manual_host.kgr")).unwrap();
    let host = root.child(DefinitionKind::HostType, "Host", 0).unwrap();
    let call = import(Ty::host(host));
    assert_eq!(
        verify_native_call(ValueType::Unit, &call, &[ValueType::HostHandle]),
        Ok(())
    );
    assert_eq!(
        verify_native_call(ValueType::Unit, &call, &[ValueType::HeapObject]),
        Err(ContractError::TypeMismatch {
            context: "native call argument",
            expected: ValueType::HostHandle,
            found: ValueType::HeapObject,
        }),
    );
}
