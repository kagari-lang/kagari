use crate::{
    instruction::{BytecodeInstruction, CallTarget, Slot},
    module::{
        BytecodeFunction, BytecodeModule, CallableTarget, FunctionMetadata, InterfaceMethodSlot,
        InterfaceTableRecord,
    },
    verifier::{BytecodeVerificationError, verify_interface_tables},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{FnDecl, callable::CallableImplementation},
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTable, PublicItem,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    ids::FunctionRef,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

#[test]
fn tuple_wrapper_requires_the_exact_closed_table_route() {
    let placement = ModuleIdentity::single_file("tuple-bridge");
    let root = DefinitionId::root(placement.clone()).unwrap();
    let hash = Protocol::Hash.definition();
    let member = hash.child(DefinitionKind::Method, "hash", 0).unwrap();
    let interface = NominalTy {
        declaration: hash,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let tuple = |ty| Ty::tuple(vec![Ty::builtin(ty), Ty::builtin(BuiltinType::Bool)]);
    let receiver = tuple(BuiltinType::I32);
    let key =
        |receiver| InterfaceTableKey::intrinsic(placement.clone(), receiver, interface.clone());
    let table = InterfaceTable {
        method_origins: vec![],
        associated_type_families: vec![],
        associated_consts: vec![],
        key: key(receiver.clone()),
        name: "tuple hash".into(),
        generic_params: vec![],
        bounds: vec![],
        trait_type: Ty::interface(interface.clone()),
        for_type: receiver.clone(),
        methods: vec![FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: "hash".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "self".into(),
                    mutable: false,
                    ty: receiver.clone(),
                }],
                return_type: Ty::builtin(BuiltinType::I64),
            },
        }],
    };
    let wrapper = FunctionRef::new(0);
    let helper = FunctionRef::new(1);
    let shim = BytecodeFunction {
        id: wrapper,
        identity: table.key.wrapper(&member),
        metadata: FunctionMetadata {
            params: vec![ValueType::HeapObject],
            parameter_slots: vec![Slot::new(0)],
            ..Default::default()
        },
        instructions: vec![
            BytecodeInstruction::Call {
                dst: Some(Slot::new(1)),
                callee: CallTarget::Function(helper),
                args: vec![Slot::new(0)],
            },
            BytecodeInstruction::Return(Some(Slot::new(1))),
        ],
        ..Default::default()
    };
    let make_helper = |receiver: Ty| {
        let mut function = BytecodeFunction {
            id: helper,
            identity: Some(ConcreteFunctionIdentity {
                generated: Some(
                    GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                        protocol: Protocol::Hash,
                        receiver: receiver.clone(),
                        interface: None,
                    })
                    .into(),
                ),
                declaration: root.clone(),
                arguments: vec![],
            }),
            ..Default::default()
        };
        function
            .metadata
            .semantic
            .params
            .insert(0, receiver.clone());
        function.metadata.semantic.result = Some(Ty::builtin(BuiltinType::I64));
        function.metadata.semantic.protocol_adapter = Some(NativeCallableRequirement {
            receiver,
            interface: interface.clone(),
            member: member.clone(),
            arguments: vec![],
        });
        assert!(
            function
                .metadata
                .semantic
                .protocol_adapter_valid(function.identity.as_ref())
        );
        function
    };
    let linked = InterfaceTableRecord {
        view: None,
        key: table.key.clone(),
        arguments: vec![],
        methods: vec![InterfaceMethodSlot {
            method: member.clone(),
            target: CallableTarget::Script(wrapper),
        }],
        parents: vec![],
    };
    let mut valid = BytecodeModule {
        identity: placement.clone(),
        public_items: vec![PublicItem::InterfaceTable(Box::new(table))],
        interface_tables: vec![linked],
        functions: vec![shim, make_helper(receiver)],
        ..Default::default()
    };
    let check = |module: &BytecodeModule| verify_interface_tables(module, &Default::default());
    assert_eq!(check(&valid), Ok(()));
    let rejected = Err(BytecodeVerificationError::InvalidInterfaceTable);

    // Both replacement keys have the same arity and physical signature, but
    // neither is for the receiver selected by this table.
    let mut wrong_wrapper = valid.clone();
    wrong_wrapper.functions[0].identity = key(tuple(BuiltinType::U64)).wrapper(&member);
    assert_eq!(check(&wrong_wrapper), rejected);

    let mut wrong_helper = valid.clone();
    wrong_helper.functions[1] = make_helper(tuple(BuiltinType::U64));
    assert_eq!(check(&wrong_helper), rejected);

    valid.interface_tables[0].methods.clear();
    assert_eq!(check(&valid), rejected);
}
