use super::module_nested_count_limit;
use crate::{
    artifact::{
        ArtifactValidationError, MAX_ARTIFACT_NESTED_RECORDS, MAX_ARTIFACT_TABLE_RECORDS,
        validate_program_resource_limits,
    },
    module::{BytecodeFunction, BytecodeModule, FunctionRecord, InterfaceTableRecord},
    program::{BytecodeProgram, ModuleRef, updates},
};
use kagari_abi::representation::ValueType;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_contract::{
    ids::FunctionRef,
    types::{
        CallableAdapterKey, ConcreteFunctionIdentity, GeneratedEntry,
        bridges::{BridgeWrapper, InterfaceTableKey, ProtocolHelper},
        named::FunctionOrigin,
    },
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, substitution::MAX_TYPE_DEPTH},
};

#[test]
fn nested_key_budget_charges_each_serialized_copy_of_an_adapter_and_its_owner() {
    let mut module = BytecodeModule::default();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let foreign = DefinitionId::root(ModuleIdentity::single_file("foreign")).unwrap();
    let authored = foreign
        .child(DefinitionKind::Method, "default", 0)
        .unwrap()
        .child(DefinitionKind::Function, "local", 0)
        .unwrap();
    let scalar = Ty::Builtin(BuiltinType::I32);
    let owner = ConcreteFunctionIdentity {
        declaration: root.clone(),
        arguments: vec![scalar.clone()],
        generated: Some(
            GeneratedEntry::RelocatedLocal {
                authored: authored.clone(),
            }
            .into(),
        ),
    };
    let declaration = root.child(DefinitionKind::Trait, "Callable", 0).unwrap();
    let output = declaration
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    let key = ConcreteFunctionIdentity {
        declaration: root,
        arguments: vec![],
        generated: Some(
            GeneratedEntry::CallableAdapter(CallableAdapterKey {
                owner: owner.clone().into(),
                site: 0,
                receiver: Ty::Array(Box::new(scalar.clone())),
                interface: NominalTy {
                    declaration,
                    arguments: vec![scalar.clone()],
                    associated_types: [(output, scalar)].into(),
                },
            })
            .into(),
        ),
    };
    module.functions.push(BytecodeFunction {
        id: FunctionRef::new(0),
        identity: Some(key.clone()),
        name: String::new(),
        parameter_count: 0,
        slot_count: 0,
        metadata: Default::default(),
        instructions: vec![],
    });
    module.function_table.push(FunctionRecord {
        id: FunctionRef::new(0),
        identity: Some(key),
        name: String::new(),
        params: vec![],
        return_type: ValueType::Unit,
        effects: Default::default(),
    });
    // Per copy: two identity nodes, one owner argument, two receiver nodes,
    // one nominal record, one interface argument, and one associated binding type.
    let start = MAX_ARTIFACT_TABLE_RECORDS - 16;
    let mut total = start;
    assert!(module_nested_count_limit(&module, &mut total));
    assert_eq!(total, MAX_ARTIFACT_TABLE_RECORDS);

    // The relocated local is serialized a third time, in its provenance record.
    module.function_origins.push(FunctionOrigin {
        placement: owner,
        authored,
    });
    total = start;
    assert!(!module_nested_count_limit(&module, &mut total));
}

#[test]
fn resource_preflight_rejects_deep_intrinsic_keys_without_other_type_copies() {
    let mut program = BytecodeProgram {
        update_evidence: updates::empty(),
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule::default()],
    };
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Trait, "Protocol", 0).unwrap();
    let member = declaration
        .child(DefinitionKind::Method, "call", 0)
        .unwrap();
    let receiver = (0..MAX_TYPE_DEPTH).fold(Ty::Builtin(BuiltinType::I32), |ty, _| {
        Ty::Array(Box::new(ty))
    });
    let table = InterfaceTableKey::intrinsic(
        root.module().clone(),
        receiver,
        NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        },
    );
    program.modules[0]
        .interface_tables
        .push(InterfaceTableRecord {
            key: table.clone(),
            view: None,
            arguments: vec![],
            methods: vec![],
            parents: vec![],
        });
    let cancel = CancellationToken::default();
    let assert_preflight_limit = |program: &BytecodeProgram| {
        assert!(matches!(
            validate_program_resource_limits(program, &cancel),
            Err(ArtifactValidationError::ResourceLimit(
                "nested module record limit exceeded"
            ))
        ));
    };
    assert_preflight_limit(&program);

    program.modules[0].interface_tables.clear();
    program.modules[0].function_table.push(FunctionRecord {
        id: FunctionRef::new(0),
        name: String::new(),
        params: vec![],
        return_type: ValueType::Unit,
        effects: Default::default(),
        identity: Some(ConcreteFunctionIdentity {
            declaration: root,
            arguments: vec![],
            generated: Some(GeneratedEntry::BridgeWrapper(BridgeWrapper { table, member }).into()),
        }),
    });
    assert_preflight_limit(&program);
}

#[test]
fn closed_helper_key_bounds_its_nominal_argument_vector() {
    let mut module = BytecodeModule::default();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let scalar = Ty::Builtin(BuiltinType::I32);
    module.function_table.push(FunctionRecord {
        id: FunctionRef::new(0),
        name: String::new(),
        params: vec![],
        return_type: ValueType::Unit,
        effects: Default::default(),
        identity: Some(ConcreteFunctionIdentity {
            arguments: vec![],
            generated: Some(
                GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                    protocol: Protocol::Add,
                    receiver: scalar.clone(),
                    interface: Some(NominalTy {
                        declaration: root.child(DefinitionKind::Trait, "Add", 0).unwrap(),
                        arguments: vec![scalar; MAX_ARTIFACT_NESTED_RECORDS + 1],
                        associated_types: Default::default(),
                    }),
                })
                .into(),
            ),
            declaration: root,
        }),
    });
    let mut total = 0;
    assert!(!module_nested_count_limit(&module, &mut total));
}
