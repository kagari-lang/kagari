use super::*;
use crate::{
    artifact::KbcArtifact,
    instruction::{BytecodeInstruction, CallTarget, ConstantId, ConstantOperand, Slot},
    module::{
        BytecodeFunction, BytecodeSemanticSlots, FunctionMetadata, FunctionRecord,
        InstructionOrigin, indexed_comparison::IndexedEvidence,
    },
    program::{BytecodeProgram, ModuleRef, verified::VerifiedBytecodeProgram, verify_program},
    trait_bounds::preparation::VerificationResources,
    verifier::{BytecodeVerificationError, verify_module},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{ConstDef, FnDecl, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::{
        ClosureKind, GeneratedEntry, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    statics::{StaticContract, StaticDescriptor},
    updates::{
        demands::{Coverage, check_coverage, publication_demands},
        initializers::compare_initializers,
    },
};
use kagari_types::{
    declaration::FnSignatureCore,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

fn fixture() -> BytecodeProgram {
    let identity = ModuleIdentity::single_file("evidence");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "answer", 0).unwrap();
    let instance = ConcreteFunctionIdentity {
        generated: None,
        declaration: declaration.clone(),
        arguments: vec![],
    };
    let result = Ty::builtin(BuiltinType::I32);
    let function = BytecodeFunction {
        id: FunctionRef::new(0),
        identity: Some(instance.clone()),
        name: "answer".into(),
        parameter_count: 0,
        slot_count: 1,
        metadata: FunctionMetadata {
            semantic: BytecodeSemanticSlots {
                result: Some(result.clone()),
                slots: [(0, result.clone())].into(),
                ..Default::default()
            },
            return_type: ValueType::I32,
            slots: vec![ValueType::I32],
            origins: (0..2)
                .map(|instruction| InstructionOrigin {
                    instruction,
                    span: Default::default(),
                    line: None,
                    column: None,
                })
                .collect(),
            ..Default::default()
        },
        instructions: vec![
            BytecodeInstruction::LoadConst {
                dst: Slot::new(0),
                constant: ConstantId::new(0),
            },
            BytecodeInstruction::Return(Some(Slot::new(0))),
        ],
    };
    let record = FunctionRecord {
        id: function.id,
        identity: function.identity.clone(),
        name: function.name.clone(),
        params: vec![],
        return_type: ValueType::I32,
        effects: Default::default(),
    };
    let module = BytecodeModule {
        identity,
        constants: vec![ConstantOperand::I32(42)],
        types: vec![ValueType::I32],
        functions: vec![function],
        function_table: vec![record],
        named_declarations: vec![NamedDeclaration {
            declaration: declaration.clone(),
            visibility: Visibility::Private,
            ambiguous_local_body: None,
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
    };
    let modules = vec![module];
    let update_evidence = build(
        &modules,
        EvidenceInputs {
            sources: vec![SourceRecord {
                declaration: declaration.clone(),
                generic: None,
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
    BytecodeProgram {
        root: ModuleRef::new(0),
        modules,
        exports: Default::default(),
        update_evidence,
    }
}

#[test]
fn update_evidence_bytecode_requires_complete_actual_body_and_portable_certificate() {
    let program = fixture();
    let verified = VerifiedBytecodeProgram::new(program.clone(), &Default::default()).unwrap();
    assert_eq!(verified.update_coverage().evidence.bodies.len(), 1);
    let artifact =
        KbcArtifact::from_program(program.clone(), Default::default(), &Default::default())
            .unwrap();
    let bytes = artifact.to_bytes().unwrap();

    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    let mut missing = program.clone();
    missing.update_evidence = empty();
    assert!(verify_program(&missing, &Default::default()).is_err());
    let mut detached = program.clone();
    detached.update_evidence.sources[0].bodies.clear();
    assert!(verify_program(&detached, &Default::default()).is_err());
    let mut missing_source = program.clone();
    missing_source.update_evidence.sources.clear();
    assert!(verify_program(&missing_source, &Default::default()).is_err());
    let mut wrong_target = program.clone();
    wrong_target.update_evidence.targets[0].function = FunctionRef::new(1);
    assert!(verify_program(&wrong_target, &Default::default()).is_err());
    let mut changed = program.clone();
    changed.modules[0].constants[0] = ConstantOperand::I32(43);
    assert!(verify_program(&changed, &Default::default()).is_err());
    changed.update_evidence = project(
        &changed.modules,
        &program.update_evidence,
        &Default::default(),
    )
    .unwrap();
    verify_program(&changed, &Default::default()).unwrap();
    assert_eq!(
        changed.update_evidence.bodies[0].instructions,
        program.update_evidence.bodies[0].instructions
    );
    assert_ne!(
        changed.update_evidence.bodies[0].actual_instructions,
        program.update_evidence.bodies[0].actual_instructions
    );
    let mut classified = program.clone();
    classified.update_evidence.bodies[0].classification = BodyClassification::Closure(
        classified.update_evidence.bodies[0]
            .requirement
            .origin
            .clone(),
    );
    assert!(verify_program(&classified, &Default::default()).is_err());
    let mut moved = program;
    moved.modules[0]
        .constants
        .insert(0, ConstantOperand::I32(99));
    let BytecodeInstruction::LoadConst { constant, .. } =
        &mut moved.modules[0].functions[0].instructions[0]
    else {
        unreachable!()
    };
    *constant = ConstantId::new(1);
    verify_program(&moved, &Default::default()).unwrap();
}

fn static_fixture() -> BytecodeProgram {
    let mut program = fixture();
    let module = &mut program.modules[0];
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Static, "STATE", 0).unwrap();
    let mut initializer = module.functions[0].clone();
    initializer.id = FunctionRef::new(1);
    initializer.name = "initialize_state".into();
    initializer.identity = Some(ConcreteFunctionIdentity {
        generated: None,
        declaration: declaration.clone(),
        arguments: vec![],
    });
    initializer.instructions[0] = BytecodeInstruction::Call {
        dst: Some(Slot::new(0)),
        callee: CallTarget::Function(FunctionRef::new(0)),
        args: vec![],
    };
    let mut record = module.function_table[0].clone();
    record.id = initializer.id;
    record.identity = initializer.identity.clone();
    record.name = initializer.name.clone();
    module.function_table.push(record);
    module.module_slots.push(StaticDescriptor {
        contract: StaticContract {
            declaration,
            supplier: module.identity.clone(),
            name: "STATE".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: true,
            visibility: Visibility::Private,
        },
        initializer: initializer.id,
    });
    module.functions.push(initializer);
    fixtures::certify(program)
}

#[test]
fn static_initializer_keys_are_required_for_linked_products() {
    let mut program = static_fixture();
    let cancel = CancellationToken::default();
    let module = &mut program.modules[0];
    let initializer = module.module_slots[0].initializer;
    let index = initializer.index();
    verify_module(module, &cancel).unwrap();

    let mut applied = module.clone();
    let identity = applied.functions[index].identity.as_mut().unwrap();
    identity.arguments.push(Ty::builtin(BuiltinType::I32));
    applied.function_table[index].identity = Some(identity.clone());
    assert!(matches!(
        verify_module(&applied, &cancel),
        Err(BytecodeVerificationError::InvalidPublicAbi)
    ));

    let mut orphan = module.clone();
    orphan.module_slots.clear();
    assert!(matches!(
        verify_module(&orphan, &cancel),
        Err(BytecodeVerificationError::InvalidFunctionIdentity { function }) if function == initializer
    ));

    module.functions[index].identity = None;
    module.function_table[index].identity = None;
    verify_module(module, &cancel).unwrap();
    assert!(matches!(
        verify_program(&program, &cancel),
        Err(BytecodeVerificationError::InvalidPublicAbi)
    ));
}

#[test]
fn static_inventory_and_local_recipe_survive_source_free_admission() {
    let program = static_fixture();
    let declaration = program.modules[0].module_slots[0]
        .contract
        .declaration
        .clone();
    verify_program(&program, &Default::default()).unwrap();
    assert_eq!(
        program.update_evidence.initializers,
        vec![StaticInitializer {
            declaration: declaration.clone()
        }]
    );
    assert!(matches!(
        program.update_evidence.bodies[1]
            .requirement
            .calls
            .as_slice(),
        [CallRequirement::Direct(_)]
    ));
    let mut missing = program.clone();
    missing.update_evidence.initializers.clear();
    assert!(verify_program(&missing, &Default::default()).is_err());
    let mut duplicate = program.clone();
    duplicate
        .update_evidence
        .initializers
        .push(StaticInitializer {
            declaration: declaration.clone(),
        });
    assert!(verify_program(&duplicate, &Default::default()).is_err());
    let mut detached = program.clone();
    detached
        .update_evidence
        .sources
        .iter_mut()
        .find(|source| source.declaration == declaration)
        .unwrap()
        .bodies
        .clear();
    assert!(verify_program(&detached, &Default::default()).is_err());

    let mut candidate = program.clone();
    candidate.modules[0].constants[0] = ConstantOperand::I32(43);
    let candidate = fixtures::certify(candidate);
    verify_program(&candidate, &Default::default()).unwrap();
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Limits::default(), &cancel).unwrap();
    compare_initializers(
        &program.update_evidence,
        &candidate.update_evidence,
        &mut budget,
    )
    .unwrap();

    let mut changed = candidate;
    changed.modules[0].functions[1].instructions[0] = BytecodeInstruction::LoadConst {
        dst: Slot::new(0),
        constant: ConstantId::new(0),
    };
    let changed = fixtures::certify(changed);
    verify_program(&changed, &Default::default()).unwrap();
    assert_eq!(
        compare_initializers(
            &program.update_evidence,
            &changed.update_evidence,
            &mut budget
        ),
        Err(UpdateError::InitializerChange { declaration })
    );
}

#[test]
fn preserved_body_and_static_recipe_references_need_the_consumer_closure() {
    let cancel = CancellationToken::default();
    let mut program = static_fixture();
    let supplier = ModuleIdentity::single_file("supplier");
    let declaration = DefinitionId::root(supplier.clone())
        .unwrap()
        .child(DefinitionKind::Const, "VALUE", 0)
        .unwrap();
    let consumer = ModuleRef::new(0);
    let root = ModuleRef::new(1);
    let facade = ModuleRef::new(2);
    let provider = ModuleRef::new(3);
    program.root = root;
    program.modules[consumer.index()].dependencies = vec![facade];
    let constant = ConstDef {
        name: "VALUE".into(),
        ty: Ty::builtin(BuiltinType::I32),
        value: "const-v1:i32:7".into(),
    };
    program.modules.extend([
        BytecodeModule {
            identity: ModuleIdentity::single_file("root"),
            dependencies: vec![consumer, provider],
            ..Default::default()
        },
        BytecodeModule {
            identity: ModuleIdentity::single_file("facade"),
            dependencies: vec![provider],
            ..Default::default()
        },
        BytecodeModule {
            identity: supplier,
            public_items: vec![PublicItem::Const(constant.clone())],
            named_declarations: vec![NamedDeclaration {
                declaration: declaration.clone(),
                visibility: Visibility::Public,
                ambiguous_local_body: None,
                contract: NamedContract::Constant(constant),
            }],
            ..Default::default()
        },
    ]);
    let mut program = fixtures::certify(program);

    let rejected = BytecodeVerificationError::UpdateEvidence(UpdateError::InvalidEvidence);
    let mut body = program.clone();
    body.update_evidence.bodies[0].instructions[0]
        .operands
        .push(CanonicalOperand::Declaration(declaration.clone()));
    verify_program(&body, &cancel).unwrap();
    body.modules[facade.index()].dependencies.clear();
    assert_eq!(verify_program(&body, &cancel), Err(rejected.clone()));

    let static_name = &program.modules[consumer.index()].module_slots[0]
        .contract
        .declaration;
    program
        .update_evidence
        .sources
        .iter_mut()
        .find(|source| &source.declaration == static_name)
        .unwrap()
        .inputs
        .push(CanonicalOperand::Declaration(declaration));
    verify_program(&program, &cancel).unwrap();
    program.modules[facade.index()].dependencies.clear();
    assert_eq!(verify_program(&program, &cancel), Err(rejected));
}

fn static_child_without_creation() -> BytecodeProgram {
    let mut program = static_fixture();
    let module = &mut program.modules[0];
    let parent = module.functions[1].identity.clone().unwrap();
    let child = ConcreteFunctionIdentity {
        declaration: DefinitionId::root(module.identity.clone()).unwrap(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: parent.clone().into(),
                site: 0,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
    };
    let mut function = module.functions[0].clone();
    function.id = FunctionRef::new(2);
    function.identity = Some(child.clone());
    function.name = "closure_0".into();
    let mut record = module.function_table[0].clone();
    record.id = function.id;
    record.identity = function.identity.clone();
    record.name = function.name.clone();
    module.functions[1].instructions[0] = BytecodeInstruction::Call {
        dst: Some(Slot::new(0)),
        callee: CallTarget::Function(function.id),
        args: vec![],
    };
    let grandchild = ConcreteFunctionIdentity {
        declaration: child.declaration.clone(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: child.clone().into(),
                site: 0,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
    };
    let mut nested_function = function.clone();
    nested_function.id = FunctionRef::new(3);
    nested_function.identity = Some(grandchild.clone());
    nested_function.name = "nested".into();
    let mut nested_record = record.clone();
    nested_record.id = nested_function.id;
    nested_record.identity = nested_function.identity.clone();
    nested_record.name = nested_function.name.clone();
    function.instructions[0] = BytecodeInstruction::Call {
        dst: Some(Slot::new(0)),
        callee: CallTarget::Function(nested_function.id),
        args: vec![],
    };
    module.functions.extend([function, nested_function]);
    module.function_table.extend([record, nested_record]);
    module.constants.push(ConstantOperand::I32(43));
    let mut sources = program.update_evidence.sources.clone();
    sources
        .iter_mut()
        .find(|source| source.declaration == module.module_slots[0].contract.declaration)
        .unwrap()
        .bodies
        .extend([child.clone(), grandchild.clone()]);
    let mut classifications = program
        .update_evidence
        .bodies
        .iter()
        .map(|body| (body.requirement.origin.clone(), body.classification.clone()))
        .collect::<HashMap<_, _>>();
    classifications.insert(child.clone(), BodyClassification::Closure(parent));
    classifications.insert(grandchild, BodyClassification::Closure(child));
    program.update_evidence = build(
        &program.modules,
        EvidenceInputs {
            sources,
            initializers: program.update_evidence.initializers.clone(),
            selections: vec![],
            classifications,
        },
        &Default::default(),
    )
    .unwrap();
    program
}

#[test]
fn static_child_cannot_forge_lexical_owner_without_a_creation_instruction() {
    let program = static_child_without_creation();
    verify_program(&program, &Default::default()).unwrap();
    let child = program.modules[0].functions[2].identity.clone().unwrap();
    assert!(matches!(
        program.update_evidence.bodies[1].requirement.calls.as_slice(),
        [CallRequirement::RetainedBody(application)] if application.body == child
    ));
    let unrelated = program.modules[0].functions[0].identity.clone().unwrap();
    let nested = program.modules[0].functions[3].identity.as_ref().unwrap();
    for classification in [
        BodyClassification::Closure(unrelated.clone()),
        BodyClassification::Async(unrelated.clone()),
        BodyClassification::Resume(unrelated.clone()),
        BodyClassification::Adapter(unrelated.clone()),
    ] {
        let mut forged = program.clone();
        forged.update_evidence.bodies[2].classification = classification;
        for source in &mut forged.update_evidence.sources {
            source
                .bodies
                .retain(|body| body != &child && body != nested);
            if source.declaration == unrelated.declaration {
                source.bodies.extend([child.clone(), nested.clone()]);
            }
        }
        assert!(verify_program(&forged, &Default::default()).is_err());
        assert_eq!(
            project(
                &forged.modules,
                &forged.update_evidence,
                &Default::default()
            ),
            Err(UpdateError::InvalidEvidence)
        );
    }
    let mut changed = program.clone();
    changed.modules[0].functions[3].instructions[0] = BytecodeInstruction::LoadConst {
        dst: Slot::new(0),
        constant: ConstantId::new(1),
    };
    // The indexed fallback cannot rely on evidence or a changed operand table.
    // It has to follow both generated keys back to the static declaration.
    let owner = &program.modules[0].module_slots[0].contract.declaration;
    let before = IndexedEvidence::from_module(&program.modules[0]);
    let after = IndexedEvidence::from_module(&changed.modules[0]);
    assert!(before.preserves(&before, owner));
    assert!(!after.preserves(&before, owner));
    assert!(after.preserves(&before, &unrelated.declaration));
    changed.update_evidence = project(
        &changed.modules,
        &program.update_evidence,
        &Default::default(),
    )
    .unwrap();
    verify_program(&changed, &Default::default()).unwrap();
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Limits::default(), &cancel).unwrap();
    assert_eq!(
        compare_initializers(
            &program.update_evidence,
            &changed.update_evidence,
            &mut budget
        ),
        Err(UpdateError::InitializerChange {
            declaration: program.modules[0].module_slots[0]
                .contract
                .declaration
                .clone(),
        })
    );
}

#[test]
fn update_evidence_retained_edge_needs_a_current_target_not_an_old_body() {
    let mut program = fixture();
    let target = program.update_evidence.targets[0].application.clone();
    let mut historical = program.update_evidence.clone();
    historical.bodies[0]
        .requirement
        .calls
        .push(CallRequirement::Direct(target.clone()));
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Limits::default(), &cancel).unwrap();
    let envelope = publication_demands(&historical, &mut budget).unwrap();
    // Retained historical bodies do not provide an ordinary current-call route.
    program.update_evidence = historical;
    program.update_evidence.targets.clear();

    let mut resources =
        VerificationResources::new(program.modules.iter().collect(), &cancel).unwrap();
    let scope = resources
        .scope(&(0..program.modules.len()).collect::<Vec<_>>(), &cancel)
        .unwrap();
    let coverage = Coverage {
        evidence: &program.update_evidence,
        methods: &[],
        constructions: &[],
        layouts: &[],
        natives: &[],
    };
    assert_eq!(
        check_coverage(&envelope, &coverage, &scope.catalog, &mut budget),
        Err(UpdateError::MissingTarget(target))
    );
}

#[test]
fn update_evidence_capture_free_closure_remains_body_owned_and_cannot_drop_its_edge() {
    let mut program = fixture();
    let parent = program.modules[0].functions[0].identity.clone().unwrap();
    let child = ConcreteFunctionIdentity {
        declaration: DefinitionId::root(program.modules[0].identity.clone()).unwrap(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: parent.clone().into(),
                site: 0,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
    };
    let mut body = program.modules[0].functions[0].clone();
    body.id = FunctionRef::new(1);
    body.identity = Some(child.clone());
    body.name = "closure".into();
    let mut record = program.modules[0].function_table[0].clone();
    record.id = body.id;
    record.identity = body.identity.clone();
    record.name = body.name.clone();
    program.modules[0].functions.push(body);
    program.modules[0].function_table.push(record);
    let ty = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(Ty::builtin(BuiltinType::I32)),
    });
    let owner = &mut program.modules[0];
    let function = &mut owner.functions[0];
    function.instructions[0] = BytecodeInstruction::MakeClosure {
        dst: Slot::new(0),
        function: FunctionRef::new(1),
        captures: vec![],
    };
    function.metadata.return_type = ValueType::HeapObject;
    function.metadata.slots[0] = ValueType::HeapObject;
    function.metadata.semantic.result = Some(ty.clone());
    function.metadata.semantic.slots.insert(0, ty.clone());
    function.metadata.roots = crate::module::RootSlotLayout::from_types(&function.metadata.slots);
    function.metadata.effects = EffectSet::allocation();
    owner.function_table[0].return_type = ValueType::HeapObject;
    owner.function_table[0].effects = function.metadata.effects;
    owner.types.push(ValueType::HeapObject);
    let NamedContract::Function(declaration) = &mut owner.named_declarations[0].contract else {
        unreachable!()
    };
    declaration.signature.return_type = ty;
    let mut sources = program.update_evidence.sources.clone();
    sources[0].bodies.push(child.clone());
    program.update_evidence = build(
        &program.modules,
        EvidenceInputs {
            sources,
            initializers: vec![],
            selections: vec![],
            classifications: [
                (
                    parent.clone(),
                    BodyClassification::Named(parent.declaration.clone()),
                ),
                (child.clone(), BodyClassification::Closure(parent)),
            ]
            .into(),
        },
        &Default::default(),
    )
    .unwrap();
    verify_program(&program, &Default::default()).unwrap();
    assert!(
        matches!(&program.update_evidence.bodies[0].requirement.calls[0], CallRequirement::RetainedBody(application) if application.body == child)
    );
    assert_eq!(program.update_evidence.targets.len(), 1);
    let mut omitted = program.clone();
    omitted.update_evidence.bodies[0].requirement.calls.clear();
    assert!(verify_program(&omitted, &Default::default()).is_err());
    let mut live = program;
    live.update_evidence.bodies[1].classification = BodyClassification::Named(child.declaration);
    assert!(verify_program(&live, &Default::default()).is_err());
}

#[test]
fn update_evidence_bytecode_cancellation_retains_its_error_kind() {
    let program = fixture();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        project(&program.modules, &program.update_evidence, &cancel),
        Err(UpdateError::Cancelled)
    );
}
