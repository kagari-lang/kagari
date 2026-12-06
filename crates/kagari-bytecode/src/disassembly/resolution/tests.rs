//! Resolution contracts: verified dispatch plus narrowly constructed index fixtures.

use crate::{
    disassembly::{
        descriptors::References,
        instructions::write_instruction,
        presentation::DisplayContext,
        resolution::{Resolution, TraitSource},
    },
    instruction::{BytecodeInstruction, CallTarget, Slot},
    module::{
        BytecodeFunction, BytecodeModule, FunctionMetadata, FunctionRecord, InterfaceTableRecord,
        RootSlotLayout,
    },
    program::{BytecodeProgram, ModuleRef, verified::VerifiedBytecodeProgram},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_exec::{
    abi::representation::ValueType,
    call_contracts::interface::InterfaceCallContract,
    declarations::{FnDecl, NativeDeclaration, TraitDef, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, InterfaceTableApplication, PublicItem,
        TraitContract,
    },
    ids::FunctionRef,
    layout::StructLayout,
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
    },
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};

fn module(name: &str) -> BytecodeModule {
    BytecodeModule {
        identity: ModuleIdentity::root(name),
        ..Default::default()
    }
}

fn integer() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

fn method(name: &str, receiver: Ty) -> FnDecl {
    FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Required,
        signature: FnSignatureCore {
            name: name.into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                ty: receiver,
                mutable: false,
            }],
            return_type: integer(),
        },
    }
}

#[test]
fn verified_dynamic_dispatch_resolves_declared_member_and_signature_without_an_impl() {
    for private in [false, true] {
        let mut owner = module("owner");
        let root = DefinitionId::root(owner.identity.clone()).unwrap();
        let declaration = root.child(DefinitionKind::Trait, "Reader", 0).unwrap();
        let interface = NominalTy {
            declaration: declaration.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        };
        let abi = TraitDef {
            associated_consts: vec![],
            name: "Reader".into(),
            supertraits: vec![],
            generic_params: vec![],
            bounds: vec![],
            methods: vec![
                method("zeta", Ty::self_type(declaration.clone())),
                method("alpha", Ty::self_type(declaration.clone())),
            ],
            associated_types: vec![],
            conversion_adapter: None,
        };
        let contract = TraitContract {
            declaration: declaration.clone(),
            abi: abi.clone(),
        };
        if private {
            owner.trait_contracts.push(contract.clone());
        } else {
            owner.public_items.push(PublicItem::Trait(abi));
        }
        let mut caller = module("caller");
        caller.dependencies.push(ModuleRef::new(1));
        caller.trait_references.push(contract);
        caller.types = vec![ValueType::HeapObject, ValueType::I32];
        let mut metadata = FunctionMetadata {
            params: vec![ValueType::HeapObject],
            return_type: ValueType::I32,
            slots: [
                vec![ValueType::HeapObject, ValueType::I32],
                vec![ValueType::HeapObject],
            ]
            .concat(),
            ..Default::default()
        };
        metadata.roots = RootSlotLayout::from_types(&metadata.slots);
        metadata
            .semantic
            .params
            .insert(0, Ty::interface(interface.clone()));
        metadata
            .semantic
            .slots
            .insert(0, Ty::interface(interface.clone()));
        metadata
            .semantic
            .slots
            .insert(2, Ty::interface(interface.clone()));
        metadata.semantic.slots.insert(1, integer());
        metadata.semantic.result = Some(integer());
        let call = BytecodeInstruction::Call {
            dst: Some(Slot::new(1)),
            callee: CallTarget::InterfaceMethod {
                module: ModuleRef::new(1),
                contract: Box::new(InterfaceCallContract {
                    constructions: vec![],
                    normalizations: vec![],
                    receiver: None,
                    operations: vec![],
                    interface,
                    method_slot: 1,
                    arguments: vec![],
                }),
            },
            args: vec![Slot::new(0)],
        };
        caller.function_table.push(FunctionRecord {
            id: FunctionRef::new(0),
            identity: None,
            name: "dispatch".into(),
            params: metadata.params.clone(),
            return_type: metadata.return_type,
            effects: metadata.effects,
        });
        caller.functions.push({
            let parameter_base: usize = 2;
            let fixture_instructions = vec![
                BytecodeInstruction::Move {
                    dst: Slot::new(0),
                    src: Slot::new(parameter_base),
                },
                call,
                BytecodeInstruction::Return(Some(Slot::new(1))),
            ];
            let mut fixture_metadata: crate::module::FunctionMetadata = metadata;
            if fixture_metadata.parameter_slots.is_empty() {
                fixture_metadata.parameter_slots =
                    (0..1).map(|i| Slot::new(parameter_base + i)).collect();
            }
            if fixture_metadata.origins.is_empty() {
                fixture_metadata.origins = (0..fixture_instructions.len())
                    .map(|instruction| crate::module::InstructionOrigin {
                        span: Default::default(),
                        line: None,
                        column: None,
                        instruction,
                    })
                    .collect();
            }
            BytecodeFunction {
                id: FunctionRef::new(0),
                identity: None,
                name: "dispatch".into(),
                parameter_count: 1,
                slot_count: u32::try_from(fixture_metadata.slots.len()).unwrap(),
                metadata: fixture_metadata,
                instructions: fixture_instructions,
            }
        });
        let verified = VerifiedBytecodeProgram::new(
            crate::program::updates::fixtures::certify(BytecodeProgram {
                update_evidence: crate::program::updates::empty(),
                root: ModuleRef::new(0),
                modules: vec![caller, owner],
                exports: Default::default(),
            }),
            &Default::default(),
        )
        .unwrap();
        let program = verified.program();
        let resolution = Resolution::new(program);
        let display = DisplayContext;
        let reference = resolution.trait_reference(1, declaration);
        assert_eq!(
            reference.source,
            if private {
                TraitSource::Contract
            } else {
                TraitSource::PublicItem
            }
        );
        let mut output = Vec::new();
        References::collect(&resolution, &[(0, 0), (0, 0)])
            .write(&mut output, &display, &resolution)
            .unwrap();
        write_instruction(
            &mut output,
            &display,
            &resolution,
            0,
            &program.modules[0].functions[0].instructions[1],
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.matches(" trait owner::Reader").count(), 1);
        assert!(output.contains("method_slot=1 member=owner::Reader::alpha"));
        assert!(output.contains("declared_signature receiver_access=none"));
        assert!(output.contains("param#0 name=\"self\" type=Self<owner::Reader> mutable=false"));
        assert!(output.contains("result=i32"));
        assert!(output.contains(&format!(
            "declaration={reference}, method_slot=1, member=owner::Reader::alpha"
        )));
        assert!(
            !output.contains("interface#"),
            "dynamic dispatch must not invent an impl table"
        );
    }
}

#[test]
fn indexes_preserve_owner_native_signature_canonical_table_and_local_layout_selection() {
    let mut caller = module("caller");
    let mut owner = module("owner");
    let root = DefinitionId::root(owner.identity.clone()).unwrap();
    let entry = root.child(DefinitionKind::Function, "entry", 0).unwrap();
    let interface_id = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let member = interface_id
        .child(DefinitionKind::Method, "read", 0)
        .unwrap();
    let table = root.child(DefinitionKind::Impl, "table", 0).unwrap();
    let structure = root.child(DefinitionKind::Struct, "Value", 0).unwrap();
    let interface = NominalTy {
        declaration: interface_id,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let instance = ConcreteFunctionIdentity {
        generated: None,
        declaration: entry.clone(),
        arguments: vec![],
    };
    let signature = Signature {
        params: vec![integer()],
        result: integer(),
    };
    let import = NativeImport {
        receiver_access: None,
        result_adapter: None,
        generic: None,
        instance: instance.clone(),
        binding: entry.clone(),
        signature: signature.clone(),
        requirements: vec![],
        callables: vec![],
    };
    caller.native_imports.push(import.clone());
    let mut wrong_signature = import.clone();
    wrong_signature.signature.result = Ty::builtin(BuiltinType::Bool);
    owner.native_imports.extend([wrong_signature, import]);
    owner.native_declarations.push(NativeDeclaration {
        path_operation: None,
        declaration: entry.clone(),
        concrete_result: None,
        callable_requirements: vec![],
        function: FnDecl {
            implementation: CallableImplementation::Native(entry.clone()),
            ..method("entry", integer())
        },
    });
    let parameter = GenericParam {
        owner: (&table).into(),
        position: 0,
    };
    owner
        .public_items
        .push(PublicItem::InterfaceTable(Box::new(InterfaceTable {
            method_origins: Vec::new(),
            associated_type_families: vec![],
            associated_consts: vec![],
            key: table.clone().into(),
            name: "table".into(),
            generic_params: vec![parameter.clone()],
            bounds: vec![],
            trait_type: Ty::interface(interface.clone()),
            for_type: parameter.as_type(),
            methods: vec![],
        })));
    for arguments in [vec![], vec![integer()], vec![parameter.as_type()]] {
        owner.interface_tables.push(InterfaceTableRecord {
            key: table.clone().into(),
            arguments,
            methods: vec![],
            parents: vec![],
            view: None,
        });
    }
    let layout = StructLayout {
        declaration: structure.clone(),
        arguments: vec![],
        fields: vec![],
    };
    caller.structures.push(layout.clone());
    owner.structures.extend([layout.clone(), layout]);
    owner.functions.push(BytecodeFunction {
        identity: Some(instance.clone()),
        ..Default::default()
    });
    let program = BytecodeProgram {
        update_evidence: crate::program::updates::empty(),
        root: ModuleRef::new(0),
        modules: vec![caller, owner],
        exports: Default::default(),
    };

    let resolution = Resolution::new(&program);
    let call = NativeCallableApplication {
        origin: NativeCallableOrigin::Implementation,
        requirement: NativeCallableRequirement {
            receiver: integer(),
            interface,
            member,
            arguments: vec![],
        },
        instance: instance.clone(),
        implementation: CallableImplementation::Native(entry.clone()),
        signature,
        effects: EffectSet::native_call(),
    };
    assert_eq!(resolution.native(&call), Some((1, 1)));
    assert_eq!(resolution.script(&instance), (1, 0));
    assert_eq!(
        resolution.interface(&InterfaceTableApplication {
            key: table.clone().into(),
            arguments: vec![integer()]
        }),
        (1, 1)
    );
    assert_eq!(
        resolution.interface(&InterfaceTableApplication {
            key: table.into(),
            arguments: vec![Ty::parameter(GenericParam {
                owner: entry.into(),
                position: 0
            })]
        }),
        (1, 2)
    );
    let nominal = NominalTy {
        declaration: structure,
        arguments: vec![],
        associated_types: Default::default(),
    };
    assert_eq!(resolution.structure(0, &nominal), Some((0, 0)));
    assert_eq!(resolution.structure(1, &nominal), Some((1, 0)));
    // Repeat lookup against the same output-owned indexes, without rebuilding them.
    assert_eq!(resolution.native(&call), Some((1, 1)));
}
