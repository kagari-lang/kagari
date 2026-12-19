use super::*;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{BasicBlock, MirFunction, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, ConstructionTarget, Instruction, MirValue, Terminator},
    passes::PassOptions,
    program::{
        ProgramErrorKind, construction, native, optimize_program, records::MirProgram,
        verify_program,
    },
};
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError,
};
use kagari_exec::{
    abi::representation::ValueType,
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    declarations::{FnDecl, TraitDef, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::{
        ClosureKind, GeneratedEntry, InterfaceTable, InterfaceTableApplication, ModuleContract,
        PublicItem,
        bridges::InterfaceTableKey,
        named::{ImplementationContract, NamedContract, NamedDeclaration},
    },
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
    slots::SemanticSlots,
    updates::CanonicalOperand,
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
    visibility::Visibility,
};

fn fixture() -> MirProgram {
    let identity = ModuleIdentity::single_file("evidence");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "answer", 0).unwrap();
    let instance = ConcreteFunctionIdentity {
        generated: None,
        declaration: declaration.clone(),
        arguments: vec![],
    };
    let result = Ty::builtin(BuiltinType::I32);
    let function = MirFunction {
        carriers: Default::default(),
        semantic: SemanticSlots {
            result: Some(result.clone()),
            registers: [(0, result.clone())].into(),
            ..Default::default()
        },
        id: InstanceId::new(0),
        instance: instance.clone(),
        name: "answer".into(),
        params: vec![],
        return_type: ValueType::I32,
        locals: vec![],
        temps: vec![MirTemp { ty: ValueType::I32 }],
        blocks: vec![BasicBlock {
            parameters: Vec::new(),
            edge_arguments: Default::default(),
            instructions: vec![Instruction::LoadConst {
                dst: MirValue {
                    temp: TempId::new(0),
                    ty: ValueType::I32,
                },
                constant: Constant::I32(42),
            }],
            instruction_spans: vec![Default::default()],
            instruction_scopes: vec![0],
            terminator: Some(Terminator::Return(Some(MirValue {
                temp: TempId::new(0),
                ty: ValueType::I32,
            }))),
            terminator_span: Some(Default::default()),
            terminator_scope: Some(0),
        }],
        entry: BlockId::new(0),
        effects: Default::default(),
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
    };
    let module = MirModule {
        identity: identity.clone(),
        source_name: String::new(),
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        module_slots: vec![],
        functions: vec![function],
        abi: ModuleContract {
            named_declarations: vec![NamedDeclaration {
                declaration: declaration.clone(),
                visibility: Visibility::Private,
                contract: NamedContract::Function(FnDecl {
                    host_policy: None,
                    method_policy: Default::default(),
                    implementation: CallableImplementation::Script,
                    signature: FnSignatureCore {
                        name: "answer".into(),
                        generic_params: vec![],
                        bounds: vec![],
                        params: vec![],
                        return_type: result,
                    },
                }),
            }],
            ..Default::default()
        },
    };
    let modules = vec![module];
    let evidence = build(
        &modules,
        EvidenceInputs {
            sources: vec![SourceRecord {
                declaration: declaration.clone(),
                tokens: vec![],
                inputs: vec![],
                calls: vec![],
                bodies: vec![],
            }],
            initializers: vec![],
            selections: vec![],
            classifications: [(instance, BodyClassification::Named(declaration))].into(),
        },
        &Default::default(),
    )
    .unwrap();
    MirProgram {
        interface_views: Default::default(),
        overflow: Default::default(),
        root: identity,
        modules,
        exports: Default::default(),
        update_evidence: evidence,
    }
}

#[test]
fn update_evidence_mir_is_mandatory_and_checks_the_complete_body() {
    let program = fixture();
    verify_program(program.clone(), &Default::default()).unwrap();
    let mut missing = program.clone();
    missing.update_evidence = empty();
    assert!(verify_program(missing, &Default::default()).is_err());

    // Preserved source references must still pass identity validation even
    // when no emitted instruction mentions the stale declaration.
    let mut stale = program.clone();
    let declaration = &program.modules[0].functions[0].instance.declaration;
    let old = declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Function, declaration.name().unwrap(), 1)
        .unwrap();
    stale.update_evidence.publication.sources[0]
        .inputs
        .push(CanonicalOperand::Declaration(old));
    assert!(matches!(
        verify_program(stale, &Default::default()).unwrap_err().kind,
        ProgramErrorKind::Updates(UpdateError::Identity(
            DefinitionReferenceError::InvalidContract
        ))
    ));

    for extra in [false, true] {
        let mut malformed = program.clone();
        let listing = &mut malformed.update_evidence.listings[0];
        if extra {
            listing.push(listing.last().unwrap().clone());
        } else {
            listing.pop();
        }
        assert!(matches!(
            verify_program(malformed, &Default::default())
                .unwrap_err()
                .kind,
            ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
        ));
    }

    let mut stale_frame = program.clone();
    let frame = &mut stale_frame.update_evidence.listings[0];
    let representation = frame
        .iter_mut()
        .flat_map(|record| &mut record.operands)
        .find(|operand| matches!(operand, CanonicalOperand::Representation(ValueType::I32)))
        .unwrap();
    *representation = CanonicalOperand::Representation(ValueType::F32);
    assert!(matches!(
        verify_program(stale_frame, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));

    let mut changed = program.clone();
    let Instruction::LoadConst { constant, .. } =
        &mut changed.modules[0].functions[0].blocks[0].instructions[0]
    else {
        unreachable!()
    };
    *constant = Constant::I32(43);
    let cancel = CancellationToken::default();
    for error in [
        verify_program(changed.clone(), &cancel).unwrap_err(),
        optimize_program(changed.clone(), &PassOptions::default(), &cancel).unwrap_err(),
    ] {
        assert!(matches!(
            error.kind,
            ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
        ));
    }
    changed.update_evidence = refresh(
        &changed.modules,
        &program.update_evidence,
        &Default::default(),
    )
    .unwrap();
    verify_program(changed.clone(), &Default::default()).unwrap();
    assert!(
        changed.update_evidence.publication.bodies[0]
            .initializer_code
            .is_none()
    );
    assert_ne!(
        program.update_evidence.listings[0],
        changed.update_evidence.listings[0]
    );
    let mut forged = program;
    forged.update_evidence.publication.bodies[0].classification =
        BodyClassification::Closure(forged.modules[0].functions[0].instance.clone());
    assert!(verify_program(forged, &Default::default()).is_err());
}

#[test]
fn source_associations_coalesce_discovery_but_reject_ambiguous_ownership() {
    let cancel = CancellationToken::default();
    let mut sources = fixture().update_evidence.publication.sources;
    let origin = sources[0].bodies.pop().unwrap();
    let first = sources[0].declaration.clone();
    let second = first
        .parent()
        .unwrap()
        .child(DefinitionKind::Function, "other", 0)
        .unwrap();
    sources.push(SourceRecord {
        declaration: second.clone(),
        ..sources[0].clone()
    });
    let pair = (&first, &origin);
    associate(&mut sources, [pair, pair].into_iter(), &cancel).unwrap();
    assert_eq!(sources[0].bodies.as_slice(), std::slice::from_ref(&origin));
    assert_eq!(
        associate(&mut sources, [(&second, &origin)].into_iter(), &cancel),
        Err(UpdateError::InvalidEvidence)
    );
    sources[0].bodies.push(origin);
    assert_eq!(
        associate(&mut sources, std::iter::empty(), &cancel),
        Err(UpdateError::InvalidEvidence)
    );
}

#[test]
fn generated_parent_requires_exact_role_and_immediate_concrete_key() {
    let mut program = fixture();
    let module = &mut program.modules[0];
    let declaration = module.functions[0].instance.declaration.clone();
    let NamedContract::Function(contract) = &mut module.abi.named_declarations[0].contract else {
        unreachable!()
    };
    contract.signature.generic_params.push(GenericParam {
        owner: (&declaration).into(),
        position: 0,
    });
    module.functions[0].instance.arguments = vec![Ty::builtin(BuiltinType::I32)];
    let parent = module.functions[0].instance.clone();
    let mut other = module.functions[0].clone();
    other.id = InstanceId::new(1);
    other.instance.arguments = vec![Ty::builtin(BuiltinType::I64)];
    let other_parent = other.instance.clone();
    let mut child = module.functions[0].clone();
    child.id = InstanceId::new(2);
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    child.instance = ConcreteFunctionIdentity {
        declaration: root.clone(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: parent.clone().into(),
                site: 0,
                kind: ClosureKind::AsyncFactory,
            }
            .into(),
        ),
    };
    let child_identity = child.instance.clone();
    let mut nested = child.clone();
    nested.id = InstanceId::new(3);
    nested.instance = ConcreteFunctionIdentity {
        declaration: root,
        arguments: vec![],
        generated: Some(
            GeneratedEntry::AsyncResume {
                factory: child_identity.clone().into(),
            }
            .into(),
        ),
    };
    nested.effects.may_suspend = true;
    let nested_identity = nested.instance.clone();
    module.functions.extend([other, child, nested]);
    let mut sources = program.update_evidence.publication.sources.clone();
    sources[0].bodies = vec![child_identity.clone(), nested_identity.clone()];
    program.update_evidence = build(
        &program.modules,
        EvidenceInputs {
            sources,
            initializers: vec![],
            selections: vec![],
            classifications: [
                (
                    parent.clone(),
                    BodyClassification::Named(declaration.clone()),
                ),
                (other_parent.clone(), BodyClassification::Named(declaration)),
                (
                    child_identity.clone(),
                    BodyClassification::Async(parent.clone()),
                ),
                (nested_identity, BodyClassification::Resume(child_identity)),
            ]
            .into(),
        },
        &Default::default(),
    )
    .unwrap();
    verify_program(program.clone(), &Default::default()).unwrap();
    // No creation survives. An existing specialization of the same declaration
    // still cannot become the owner of a child with different concrete arguments.
    for classification in [
        BodyClassification::Closure(parent.clone()),
        BodyClassification::Async(other_parent.clone()),
        BodyClassification::Resume(other_parent),
    ] {
        let mut forged = program.clone();
        forged.update_evidence.publication.bodies[2].classification = classification;
        assert!(verify_program(forged, &Default::default()).is_err());
    }
    // Skipping an immediate generated parent is not lexical ownership, even if
    // the proposed ancestor has the same arguments and authored provenance.
    for classification in [
        BodyClassification::Closure(parent.clone()),
        BodyClassification::Async(parent.clone()),
        BodyClassification::Resume(parent.clone()),
        BodyClassification::Adapter(parent),
    ] {
        let mut forged = program.clone();
        forged.update_evidence.publication.bodies[3].classification = classification;
        assert!(verify_program(forged, &Default::default()).is_err());
    }
}

#[test]
fn update_evidence_default_selection_has_impl_identity_and_trait_source() {
    let mut program = fixture();
    let root = DefinitionId::root(program.root.clone()).unwrap();
    // Implementing this trait for i32 requires the impl's package to own the trait.
    let api = program.root.child("api").unwrap();
    let interface = DefinitionId::root(api.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Answer", 0)
        .unwrap();
    let source = interface
        .child(DefinitionKind::Method, "answer", 0)
        .unwrap();
    let implementation = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let selected = implementation
        .child(DefinitionKind::Method, "answer", 0)
        .unwrap();
    let interface_type = Ty::interface(NominalTy {
        declaration: interface,
        arguments: vec![],
        associated_types: Default::default(),
    });
    let module = &mut program.modules[0];
    let table_application = InterfaceTableApplication {
        key: implementation.clone().into(),
        arguments: vec![],
    };
    module.interface_instances.push(table_application.clone());
    let mut authored = module.abi.named_declarations.remove(0);
    authored.declaration = source.clone();
    let NamedContract::Function(method) = authored.contract.clone() else {
        unreachable!()
    };
    module.dependencies.push(api.clone());
    module.abi.named_declarations.push(NamedDeclaration {
        declaration: implementation.clone(),
        visibility: Visibility::Private,
        contract: NamedContract::Implementation(ImplementationContract {
            generic_params: vec![],
            bounds: vec![],
            receiver: Ty::builtin(BuiltinType::I32),
            trait_type: Some(interface_type.clone()),
        }),
    });
    module.abi.public_items = vec![PublicItem::InterfaceTable(Box::new(InterfaceTable {
        method_origins: Vec::new(),
        key: implementation.clone().into(),
        name: "Answer for i32".into(),
        associated_consts: vec![],
        generic_params: vec![],
        bounds: vec![],
        trait_type: interface_type,
        for_type: Ty::builtin(BuiltinType::I32),
        methods: vec![method.clone()],
    }))];
    module.functions[0].instance.declaration = selected.clone();
    let instance = module.functions[0].instance.clone();
    // The source owner does not depend on the module that materializes its default.
    let source_module = program.modules.len();
    program.modules.push(MirModule {
        identity: api,
        source_name: String::new(),
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        module_slots: vec![],
        functions: vec![],
        abi: ModuleContract {
            named_declarations: vec![authored],
            public_items: vec![PublicItem::Trait(TraitDef {
                name: "Answer".into(),
                associated_consts: vec![],
                supertraits: vec![],
                generic_params: vec![],
                bounds: vec![],
                methods: vec![method],
                associated_types: vec![],
                conversion_adapter: None,
            })],
            ..Default::default()
        },
    });
    let mut sources = program.update_evidence.publication.sources.clone();
    sources[0].declaration = source;
    sources[0].bodies.clear();
    let mut owner = sources[0].clone();
    owner.declaration = implementation;
    sources.push(owner);
    program.update_evidence = build(
        &program.modules,
        EvidenceInputs {
            sources,
            initializers: vec![],
            selections: vec![],
            classifications: [(
                instance.clone(),
                BodyClassification::Named(selected.clone()),
            )]
            .into(),
        },
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        program.update_evidence.publication.targets[0].application,
        instance
    );
    assert!(
        program.update_evidence.publication.sources[0]
            .bodies
            .contains(&instance)
    );
    assert!(
        program
            .update_evidence
            .publication
            .sources
            .iter()
            .all(|source| source.declaration != selected)
    );
    let verified = verify_program(program.clone(), &Default::default()).unwrap();
    assert_eq!(
        verified
            .modules()
            .iter()
            .flat_map(|module| &module.interface_instances)
            .collect::<Vec<_>>(),
        &[&table_application]
    );
    let mut detached = program.clone();
    detached.update_evidence.publication.sources[0]
        .bodies
        .clear();
    assert!(matches!(
        verify_program(detached, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));
    let mut closure = program.clone();
    closure.update_evidence.publication.bodies[0].classification =
        BodyClassification::Closure(instance);
    assert_eq!(
        refresh(
            &closure.modules,
            &closure.update_evidence,
            &Default::default()
        ),
        Err(UpdateError::InvalidEvidence)
    );
    let mut required = program.clone();
    let PublicItem::Trait(contract) = &mut required.modules[source_module].abi.public_items[0]
    else {
        unreachable!()
    };
    contract.methods[0].implementation = CallableImplementation::Required;
    assert_eq!(
        refresh(
            &required.modules,
            &required.update_evidence,
            &Default::default()
        ),
        Err(UpdateError::InvalidEvidence)
    );
    let mut absent = program;
    assert!(matches!(
        absent.modules[0].abi.public_items.pop(),
        Some(PublicItem::InterfaceTable(_))
    ));
    assert_eq!(
        refresh(
            &absent.modules,
            &absent.update_evidence,
            &Default::default()
        ),
        Err(UpdateError::InvalidEvidence)
    );
}

#[test]
fn bridge_classification_requires_its_local_table_method_and_exact_body() {
    let mut program = fixture();
    let root = DefinitionId::root(program.root.clone()).unwrap();
    let interface = NominalTy {
        declaration: Protocol::Hash.definition(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let key = InterfaceTableKey::intrinsic(
        root.module().clone(),
        Ty::builtin(BuiltinType::I32),
        interface.clone(),
    );
    let declaration = interface
        .declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    let module = &mut program.modules[0];
    let NamedContract::Function(mut method) = module.abi.named_declarations.remove(0).contract
    else {
        unreachable!()
    };
    method.signature.name = "hash".into();
    let instance = key.wrapper(&declaration).unwrap();
    module.functions[0].instance = instance.clone();
    module
        .abi
        .public_items
        .push(PublicItem::InterfaceTable(Box::new(InterfaceTable {
            method_origins: Vec::new(),
            key,
            name: "bridge".into(),
            associated_consts: vec![],
            generic_params: vec![],
            bounds: vec![],
            trait_type: Ty::interface(interface),
            for_type: Ty::builtin(BuiltinType::I32),
            methods: vec![method],
        })));
    let extract = |module: &MirModule, classification| {
        build(
            std::slice::from_ref(module),
            EvidenceInputs {
                sources: vec![],
                initializers: vec![],
                selections: vec![],
                classifications: [(instance.clone(), classification)].into(),
            },
            &Default::default(),
        )
    };
    // Extraction recognizes table authority; it does not grant a verifier seal.
    let evidence = extract(
        module,
        BodyClassification::IntrinsicAdapter(instance.clone()),
    )
    .unwrap();
    assert!(evidence.publication.sources.is_empty());
    assert!(evidence.publication.targets.is_empty());
    let mut forged_identity = instance.clone();
    forged_identity
        .arguments
        .push(Ty::builtin(BuiltinType::I32));
    assert_eq!(
        extract(
            module,
            BodyClassification::IntrinsicAdapter(forged_identity)
        ),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        extract(module, BodyClassification::Named(declaration)),
        Err(UpdateError::InvalidEvidence)
    );
    let mut missing = module.clone();
    missing.abi.public_items.clear();
    assert_eq!(
        extract(
            &missing,
            BodyClassification::IntrinsicAdapter(instance.clone())
        ),
        Err(UpdateError::InvalidEvidence)
    );
    let mut wrong_method = module.clone();
    let PublicItem::InterfaceTable(table) = &mut wrong_method.abi.public_items[0] else {
        unreachable!()
    };
    table.methods[0].implementation = CallableImplementation::Required;
    assert_eq!(
        extract(
            &wrong_method,
            BodyClassification::IntrinsicAdapter(instance.clone())
        ),
        Err(UpdateError::InvalidEvidence)
    );
    program.update_evidence = evidence;
    // The constant-returning test body is not a valid protocol-forwarding bridge.
    assert!(verify_program(program, &Default::default()).is_err());
}

#[test]
fn selected_construction_checks_operands_dependencies_and_callback_target() {
    let mut program = fixture();
    let module = &mut program.modules[0];
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let read = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let view = root.child(DefinitionKind::Trait, "View", 0).unwrap();
    let selected = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let read_impl = root.child(DefinitionKind::Impl, "", 1).unwrap();
    let receiver = Ty::builtin(BuiltinType::I32);
    let nominal = |declaration| NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let contract = |name: &str| TraitDef {
        name: name.into(),
        conversion_adapter: None,
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        methods: vec![],
    };
    let mut read_contract = contract("Read");
    read_contract.methods.push(FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Required,
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                ty: Ty::self_type(read.clone()),
                mutable: false,
            }],
            return_type: Ty::builtin(BuiltinType::I32),
        },
    });
    let applied = GenericParam {
        owner: (&selected).into(),
        position: 0,
    };
    let mut read_method = read_contract.methods[0].clone();
    read_method.implementation = CallableImplementation::Script;
    read_method.signature.params[0].ty = receiver.clone();
    let method_identity = read_impl.child(DefinitionKind::Method, "read", 0).unwrap();
    module.abi.named_declarations.push(NamedDeclaration {
        declaration: method_identity.clone(),
        visibility: Visibility::Private,
        contract: NamedContract::Function(read_method.clone()),
    });
    module.abi.public_items.extend([
        PublicItem::Trait(read_contract),
        PublicItem::InterfaceTable(Box::new(InterfaceTable {
            method_origins: vec![],
            key: read_impl.clone().into(),
            name: "Read for i32".into(),
            generic_params: vec![],
            bounds: vec![],
            trait_type: Ty::interface(nominal(read.clone())),
            for_type: receiver.clone(),
            methods: vec![read_method],
            associated_consts: vec![],
        })),
        PublicItem::Trait(contract("View")),
        PublicItem::InterfaceTable(Box::new(InterfaceTable {
            method_origins: Vec::new(),
            key: selected.clone().into(),
            name: "View for tuple".into(),
            generic_params: vec![applied.clone()],
            bounds: vec![GenericBound {
                ty: applied.as_type(),
                constraints: vec![nominal(read.clone())],
            }],
            trait_type: Ty::interface(nominal(view.clone())),
            for_type: Ty::tuple(vec![applied.as_type()]),
            methods: vec![],
            associated_consts: vec![],
        })),
    ]);
    let mut target = module.functions[0].clone();
    target.instance.declaration = method_identity.clone();
    target.id = InstanceId::new(1);
    target.params.push(MirParameter {
        name: "self".into(),
        ty: ValueType::I32,
        local: LocalId::new(0),
    });
    target.semantic.params.insert(0, receiver.clone());
    module.functions.push(target);
    let function = &mut module.functions[0];
    let requirement = ConstructionRequirement {
        receiver: Ty::tuple(vec![receiver.clone()]),
        interface: nominal(view.clone()),
    };
    let application = InterfaceTableApplication {
        key: selected.clone().into(),
        arguments: vec![receiver.clone()],
    };
    let operation = NativeCallableApplication {
        origin: NativeCallableOrigin::Implementation,
        requirement: NativeCallableRequirement {
            receiver: receiver.clone(),
            interface: nominal(read.clone()),
            member: read.child(DefinitionKind::Method, "read", 0).unwrap(),
            arguments: vec![],
        },
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: method_identity,
            arguments: vec![],
        },
        implementation: CallableImplementation::Script,
        signature: Signature {
            params: vec![receiver.clone()],
            result: receiver.clone(),
        },
        effects: EffectSet::native_call(),
    };
    let construction = ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver,
            interface: nominal(read.clone()),
        },
        selection: ConstructionSelection::Declared {
            implementation: InterfaceTableApplication {
                key: read_impl.into(),
                arguments: vec![],
            },
            operations: vec![],
            constructions: vec![],
        },
    };
    // The canonical frame inventories both the tuple and the resulting view.
    function.temps = vec![
        MirTemp {
            ty: ValueType::HeapObject
        };
        2
    ];
    function
        .semantic
        .registers
        .insert(0, requirement.receiver.clone());
    function
        .semantic
        .registers
        .insert(1, Ty::interface(requirement.interface.clone()));
    function.blocks[0].instructions = vec![Instruction::MakeInterface {
        value: MirValue {
            temp: TempId::new(0),
            ty: ValueType::HeapObject,
        },
        dst: MirValue {
            temp: TempId::new(1),
            ty: ValueType::HeapObject,
        },
        target: ConstructionTarget::Declared {
            implementation: selected.clone().into(),
            arguments: application.arguments.clone(),
            operations: vec![operation.clone()],
            constructions: vec![construction.clone()],
        },
    }];
    let modules = [&*module];
    let cancel = CancellationToken::default();
    let context = Context::new(&modules, &cancel).unwrap();
    // Extraction retains the exact supplied selection and derives requirements
    // from operand types. Check the selected table and actual callback separately.
    let mut rows = Vec::new();
    let body = canonical::extract(
        &context,
        module,
        &module.functions[0],
        BodyClassification::Named(module.functions[0].instance.declaration.clone()),
        None,
        Some(canonical::Rows::Capture(&mut rows)),
    )
    .unwrap();
    let calls = rows
        .iter()
        .flat_map(|instruction| &instruction.operands)
        .filter_map(|operand| match operand {
            CanonicalOperand::Call(index) => Some(*index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls, [0]);
    let CallRequirement::Construction(witness) = &body.requirement.calls[0] else {
        panic!()
    };
    assert_eq!(witness.requirement, requirement);
    let ConstructionSelection::Declared {
        implementation,
        operations,
        constructions,
    } = &witness.selection
    else {
        panic!()
    };
    assert_eq!(implementation, &application);
    assert_eq!(operations, &[operation]);
    assert_eq!(constructions, &[construction]);
    // Once the originating body disappears, a selection must still be backed
    // by both the View application and the Read application of its bound.
    let ConstructionSelection::Declared {
        implementation: dependency,
        ..
    } = &constructions[0].selection
    else {
        unreachable!()
    };
    let check = |selections, applications: &[&InterfaceTableApplication]| {
        admission::validate_inventory(
            &UpdateEvidence {
                selections,
                ..Default::default()
            },
            &admission::Inventory {
                sources: &[],
                bodies: &[],
                initializers: &[],
                constructions: applications,
            },
            &cancel,
        )
        .map(|_| ())
    };
    let tables = [implementation, dependency];
    let retained = &body.requirement.calls[0];
    check(vec![retained.clone()], &tables).unwrap();
    assert_eq!(
        check(vec![retained.clone()], &tables[..1]),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        check(vec![retained.clone(); 2], &tables),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        check(
            vec![CallRequirement::Layout(requirement.receiver.clone())],
            &tables
        ),
        Err(UpdateError::InvalidEvidence)
    );
    let table = module
        .abi
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.key == application.key => Some(table),
            _ => None,
        })
        .unwrap();
    let matches = |witness: &ConstructionWitness| {
        construction::matches_operands(
            table,
            &application.arguments,
            &witness.requirement.receiver,
            &Ty::interface(witness.requirement.interface.clone()),
            &cancel,
        )
    };
    assert!(matches(witness));
    let validate_native = |module: &MirModule| {
        native::validate(
            module,
            |id| (&module.identity == id).then_some(module),
            || [module].into_iter(),
            |id| module.functions.iter().find(|body| &body.instance == id),
            &cancel,
        )
    };
    assert_eq!(validate_native(module), Ok(true));
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(!witness.structurally_valid(&[], &stopped));
    let mut oversized = witness.clone();
    let ConstructionSelection::Declared { operations, .. } = &mut oversized.selection else {
        unreachable!()
    };
    operations.resize(4097, operations[0].clone());
    assert!(!oversized.structurally_valid(&[], &cancel));
    for change in 0..6 {
        let mut changed = module.clone();
        let wrong = &mut changed.functions[0];
        match change {
            0 => {
                wrong
                    .semantic
                    .registers
                    .insert(0, Ty::builtin(BuiltinType::I32));
            }
            1 => {
                wrong
                    .semantic
                    .registers
                    .insert(1, Ty::interface(nominal(read.clone())));
            }
            _ => {
                let Instruction::MakeInterface {
                    target:
                        ConstructionTarget::Declared {
                            operations,
                            constructions,
                            ..
                        },
                    ..
                } = &mut wrong.blocks[0].instructions[0]
                else {
                    unreachable!()
                };
                match change {
                    2 => operations.clear(),
                    3 => constructions.clear(),
                    4 => operations[0].signature.result = Ty::builtin(BuiltinType::I8),
                    5 => {
                        operations[0].instance.declaration =
                            selected.child(DefinitionKind::Method, "read", 0).unwrap()
                    }
                    _ => unreachable!(),
                }
            }
        }
        let body = canonical::extract(
            &context,
            module,
            wrong,
            BodyClassification::Named(wrong.instance.declaration.clone()),
            None,
            None,
        )
        .unwrap();
        let CallRequirement::Construction(witness) = &body.requirement.calls[0] else {
            unreachable!()
        };
        assert_eq!(matches(witness), change >= 2, "operands {change}");
        assert_eq!(
            validate_native(&changed),
            Ok(change < 4),
            "callback {change}"
        );
    }
}

#[test]
fn update_evidence_mir_rejects_duplicate_bodies_before_scoped_references() {
    let cancel = CancellationToken::default();
    let mut program = fixture();
    let missing = DefinitionId::root(program.root.clone())
        .unwrap()
        .child(DefinitionKind::Function, "missing", 0)
        .unwrap();
    program.update_evidence.listings[0][0]
        .operands
        .push(CanonicalOperand::Declaration(missing));

    // The malformed operand must not be visited before checking the inventory.
    let mut duplicate = program.clone();
    let body = duplicate.update_evidence.publication.bodies[0].clone();
    duplicate.update_evidence.publication.bodies.push(body);
    assert!(matches!(
        verify_program(duplicate, &cancel).unwrap_err().kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));
}

#[test]
fn update_evidence_mir_cancellation_is_not_invalid_evidence() {
    let program = fixture();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        refresh(&program.modules, &program.update_evidence, &cancel),
        Err(UpdateError::Cancelled)
    );
}
