use crate::{
    instruction::{BytecodeInstruction, CallTarget, Slot},
    module::{
        BytecodeFunction, BytecodeModule, CallableTarget, FunctionMetadata, InterfaceMethodSlot,
        InterfaceTableRecord,
    },
    program::ModuleRef,
    verifier::{BytecodeVerificationError, verify_interface_tables},
};
use kagari_abi::representation::ValueType;
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_contract::{
    callable::{adapter::SharedAdapterWitness, generic::GenericBody, shared::SharedCall},
    ids::FunctionRef,
    types::{ConcreteFunctionIdentity, InterfaceBridge, InterfaceTable, PublicItem},
};
use kagari_types::{
    callable::{CallableImplementation, Signature},
    declaration::{FnDecl, Param, requirement::NativeCallableRequirement},
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

#[test]
fn tuple_wrapper_requires_the_exact_table_route() {
    let placement = ModuleIdentity::single_file("tuple-bridge");
    let root = DefinitionId::root(placement.clone()).unwrap();
    let hash = Protocol::Hash.definition();
    let member = hash.child(DefinitionKind::Method, "hash", 0).unwrap();
    let declaration = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let interface = NominalTy {
        declaration: hash,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let result = Ty::Builtin(BuiltinType::I64);
    let binder = |role| {
        BinderOwner::Tuple(Box::new(TupleBinder {
            module: placement.clone(),
            protocol: TupleProtocol::Hash,
            arity: 2,
            role,
        }))
    };
    let parameters = |owner: &BinderOwner, positions: [usize; 2]| {
        positions
            .into_iter()
            .map(|position| GenericParam {
                owner: owner.clone(),
                position,
            })
            .collect::<Vec<_>>()
    };
    let bounds = |arguments: &[Ty]| {
        arguments
            .iter()
            .map(|ty| GenericBound {
                ty: ty.clone(),
                constraints: vec![interface.clone()],
            })
            .collect::<Vec<_>>()
    };
    let table_owner = binder(TupleBinderRole::Table);
    let table_params = parameters(&table_owner, [0, 1]);
    let table_args: Vec<_> = table_params.iter().map(GenericParam::as_type).collect();
    let table_ty = Ty::Tuple(table_args.clone());
    let table = InterfaceTable {
        method_origins: vec![],
        associated_type_families: vec![],
        associated_consts: vec![],
        bridge: Some(InterfaceBridge::Intrinsic),
        declaration: declaration.clone(),
        name: "tuple hash".into(),
        generic_params: table_params,
        bounds: bounds(&table_args),
        trait_type: Ty::Trait(interface.clone()),
        for_type: table_ty.clone(),
        methods: vec![FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            name: "hash".into(),
            implementation: CallableImplementation::Script,
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                mutable: false,
                ty: table_ty,
            }],
            return_type: result.clone(),
        }],
    };
    let wrapper = FunctionRef::new(0);
    let helper = FunctionRef::new(1);
    let fixture = |owner: &BinderOwner, positions| {
        let parameters = parameters(owner, positions);
        let arguments: Vec<_> = parameters.iter().map(GenericParam::as_type).collect();
        let receiver = Ty::Tuple(arguments.clone());
        let instance = ConcreteFunctionIdentity {
            declaration: root
                .child(DefinitionKind::Function, "$derived_tuple_Hash", 2)
                .unwrap(),
            arguments: vec![],
        };
        let call = SharedCall {
            instance: instance.clone(),
            implementation: CallableImplementation::Script,
            receiver_access: None,
            signature: Signature {
                params: vec![receiver.clone()],
                result: result.clone(),
            },
            constructions: vec![],
            operations: vec![],
            arguments: arguments.clone(),
        };
        let (helper_body, helper_required, _) = SharedAdapterWitness {
            requirement: NativeCallableRequirement {
                receiver,
                interface: interface.clone(),
                member: member.clone(),
                arguments: vec![],
            },
            call: call.clone(),
        }
        .template()
        .expect("the shared helper matches the wrapper's symbolic receiver");
        let mut shim = BytecodeFunction {
            id: wrapper,
            identity: Some(ConcreteFunctionIdentity {
                declaration: declaration
                    .child(DefinitionKind::Method, "hash", 0)
                    .unwrap(),
                arguments: vec![],
            }),
            metadata: FunctionMetadata {
                params: vec![ValueType::HeapObject],
                parameter_slots: vec![Slot::new(0)],
                ..Default::default()
            },
            instructions: vec![
                BytecodeInstruction::Call {
                    dst: Some(Slot::new(1)),
                    callee: CallTarget::Shared {
                        module: ModuleRef::new(0),
                        target: CallableTarget::Script(helper),
                        contract: Box::new(call),
                    },
                    args: vec![Slot::new(0)],
                },
                BytecodeInstruction::Return(Some(Slot::new(1))),
            ],
            ..Default::default()
        };
        shim.metadata.semantic.generic = Some(GenericBody {
            parameters,
            bounds: bounds(&arguments),
        });
        let mut adapter = BytecodeFunction {
            id: helper,
            identity: Some(instance),
            ..Default::default()
        };
        adapter.metadata.semantic.generic = Some(helper_body);
        adapter.metadata.semantic.protocol_adapter = Some(helper_required);
        let template = InterfaceTableRecord {
            view: None,
            declaration: declaration.clone(),
            arguments: vec![],
            methods: vec![],
            parents: vec![],
        };
        let application = InterfaceTableRecord {
            arguments: table_args.clone(),
            methods: vec![InterfaceMethodSlot {
                method: member.clone(),
                target: CallableTarget::Script(wrapper),
                arguments: table_args.clone(),
            }],
            ..template.clone()
        };
        BytecodeModule {
            identity: placement.clone(),
            public_items: vec![PublicItem::InterfaceTable(Box::new(table.clone()))],
            interface_tables: vec![template, application],
            functions: vec![shim, adapter],
            ..Default::default()
        }
    };

    let expected = binder(TupleBinderRole::Wrapper(member.clone()));
    let check = |module: &BytecodeModule| verify_interface_tables(module, &Default::default());
    let mut valid = fixture(&expected, [0, 1]);
    assert_eq!(check(&valid), Ok(()));
    let rejected = Err(BytecodeVerificationError::InvalidInterfaceTable);
    // Rebuild the whole forwarding contract under each incorrect scope: the
    // helper still matches, so rejection must come from the wrapper's own key.
    let authored = declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap()
        .into();
    assert_eq!(check(&fixture(&authored, [0, 1])), rejected);
    assert_eq!(check(&fixture(&expected, [1, 0])), rejected);

    let mut closed = valid.clone();
    let BytecodeInstruction::Call { callee, .. } = &mut closed.functions[0].instructions[0] else {
        unreachable!();
    };
    *callee = CallTarget::Function(helper);
    // Matching the table's uninstantiated receiver is not evidence of a closed route.
    closed.functions[1]
        .metadata
        .semantic
        .protocol_adapter
        .as_mut()
        .unwrap()
        .receiver = table.for_type;
    assert_eq!(check(&closed), rejected);

    valid.interface_tables.pop();
    assert_eq!(check(&valid), rejected);
}
