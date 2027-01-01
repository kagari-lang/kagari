use crate::{
    analysis::SafepointKind,
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{
        CallTarget, Constant, Instruction, MirValue, OperationResult, SourceFunctionContract,
        Terminator,
    },
    passes::optimize,
    program::{
        MirChanges, ProgramError, ProgramErrorKind, VerifiedMirProgram, link_program,
        optimize_program,
        records::MirProgram,
        updates::{empty, fixtures::evidence},
        verify_program,
        visibility::Visibility as DependencyScope,
    },
    verify::{MirVerificationErrorKind, verify_mir},
};
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError,
};
use kagari_exec::{
    abi::representation::ValueType,
    contracts::ContractError,
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::{ConcreteFunctionIdentity, PublicItem},
    layout::{EnumLayout, EnumVariantLayout},
    numeric_exec::NumericConversion,
    operations::BinaryOp,
    statics::{StaticContract, StaticDescriptor},
    updates::{CallRequirement, CanonicalOperand, UnknownReason, UpdateError},
};
use kagari_types::{
    declaration::VariantDef,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
    visibility::Visibility,
};

use std::num::NonZeroUsize;

fn module(name: &str) -> MirModule {
    let identity = ModuleIdentity::single_file(name);
    let root = DefinitionId::root(identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "main", 0).unwrap();
    MirModule {
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        identity,
        source_name: String::new(),
        module_slots: vec![],
        abi: Default::default(),
        functions: vec![MirFunction {
            carriers: Default::default(),
            semantic: Default::default(),
            id: InstanceId::new(0),
            instance: ConcreteFunctionIdentity {
                generated: None,
                declaration,
                arguments: vec![],
            },
            name: "main".into(),
            params: vec![],
            return_type: ValueType::Unit,
            locals: vec![],
            temps: vec![],
            blocks: vec![BasicBlock {
                parameters: Vec::new(),
                edge_arguments: Default::default(),
                instructions: vec![],
                instruction_spans: vec![],
                instruction_scopes: vec![],
                terminator: Some(Terminator::Return(None)),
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
        }],
    }
}

fn verify_modules(modules: Vec<MirModule>) -> Result<VerifiedMirProgram, ProgramError> {
    verify_program(program(modules), &Default::default())
}

fn program(mut modules: Vec<MirModule>) -> MirProgram {
    // Deliberately malformed bodies must still reach the executable verifier.
    let update_evidence = evidence(&mut modules).unwrap_or_else(|_| empty());
    MirProgram {
        interface_views: Default::default(),
        overflow: Default::default(),
        root: modules[0].identity.clone(),
        modules,
        exports: Default::default(),
        update_evidence,
    }
}

#[test]
fn definition_ancestor_cannot_supply_a_missing_body_owner() {
    let cancel = Default::default();
    let mut module = module("body-owner");
    verify_mir(module.clone(), &cancel).unwrap();
    let function = &mut module.functions[0];
    let root = function.instance.declaration.parent().unwrap();
    let absent = root.child(DefinitionKind::Function, "absent", 0).unwrap();
    function.instance.declaration = absent.child(DefinitionKind::Function, "main", 0).unwrap();
    assert!(matches!(
        verify_modules(vec![module]).unwrap_err().kind,
        ProgramErrorKind::Verification(error)
            if error.kind == MirVerificationErrorKind::InvalidInstance
    ));
}

#[test]
fn private_enum_payloads_require_exact_declaration_authority() {
    let mut module = module("private-enum");
    module.functions.clear();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let choice = root.child(DefinitionKind::Enum, "Choice", 0).unwrap();
    let variant = choice.child(DefinitionKind::Variant, "Value", 0).unwrap();
    let parameter = GenericParam {
        owner: (&choice).into(),
        position: 0,
    };
    let cell = root.child(DefinitionKind::Struct, "Cell", 0).unwrap();
    let payload = Ty::structure(NominalTy {
        declaration: cell.clone(),
        arguments: vec![parameter.as_type()],
        associated_types: Default::default(),
    });
    module.abi.private_types.push(TypeDeclaration {
        declaration: choice.clone(),
        definition: TypeDef {
            name: "Choice".into(),
            kind: TypeDefKind::Enum,
            generic_params: vec![parameter.clone()],
            bounds: vec![],
            fields: vec![],
            variants: vec![VariantDef {
                name: "Value".into(),
                shape: Default::default(),
                payload: vec![payload.clone()],
            }],
        },
    });
    module.abi.private_types.push(TypeDeclaration {
        definition: TypeDef {
            name: "Cell".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![GenericParam {
                owner: (&cell).into(),
                position: 0,
            }],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
        declaration: cell,
    });
    module.enumerations.push(EnumLayout {
        declaration: choice.clone(),
        arguments: vec![parameter.as_type()],
        variants: vec![EnumVariantLayout {
            declaration: variant,
            shape: Default::default(),
            payload: vec![payload.clone()],
        }],
    });
    verify_modules(vec![module.clone()]).unwrap();
    for corruption in 0..3 {
        let mut invalid = module.clone();
        match corruption {
            0 => {
                invalid.abi.private_types[0].definition.variants[0].payload[0] =
                    Ty::builtin(BuiltinType::Bool)
            }
            1 => invalid.abi.private_types[0].definition.variants[0].name = "Other".into(),
            2 => {
                invalid.enumerations[0].arguments[0] = Ty::parameter(GenericParam {
                    owner: (&root).into(),
                    position: 0,
                })
            }
            _ => unreachable!(),
        }
        let error = verify_modules(vec![invalid]).unwrap_err();
        assert!(
            matches!(&error.kind,
            ProgramErrorKind::Verification(error) if error.kind == MirVerificationErrorKind::InvalidPublicAbi),
            "corruption {corruption}: {error:?}"
        );
    }
}

#[test]
fn char_constants_cannot_be_used_as_numeric_values() {
    let mut module = module("char");
    let function = &mut module.functions[0];
    function.return_type = ValueType::Char;
    function.semantic.result = Some(Ty::builtin(BuiltinType::Char));
    let character = MirValue {
        temp: TempId::new(0),
        ty: ValueType::Char,
    };
    let integer = MirValue {
        temp: TempId::new(1),
        ty: ValueType::I64,
    };
    let block = &mut function.blocks[0];
    for (dst, ty, constant) in [
        (character, BuiltinType::Char, Constant::Char('\0')),
        (integer, BuiltinType::U32, Constant::I64(65)),
    ] {
        function.temps.push(MirTemp { ty: dst.ty });
        function
            .semantic
            .registers
            .insert(dst.temp.index(), Ty::builtin(ty));
        block
            .instructions
            .push(Instruction::LoadConst { dst, constant });
        block.instruction_spans.push(Default::default());
        block.instruction_scopes.push(0);
    }
    block.terminator = Some(Terminator::Return(Some(character)));
    verify_mir(module.clone(), &Default::default()).unwrap();

    let result = MirValue {
        temp: TempId::new(2),
        ty: ValueType::Char,
    };
    for (invalid_operation, result_type, reason) in [
        (
            Instruction::Binary {
                dst: result,
                op: BinaryOp::Add,
                lhs: character,
                rhs: character,
            },
            BuiltinType::Char,
            "invalid binary operand representation or unlowered short-circuit operation",
        ),
        (
            Instruction::Convert {
                dst: MirValue {
                    ty: ValueType::I64,
                    ..result
                },
                src: character,
                conversion: NumericConversion {
                    source: BuiltinType::Char,
                    target: BuiltinType::U32,
                },
            },
            BuiltinType::U32,
            "invalid numeric conversion",
        ),
        (
            Instruction::Convert {
                dst: result,
                src: integer,
                conversion: NumericConversion {
                    source: BuiltinType::U32,
                    target: BuiltinType::Char,
                },
            },
            BuiltinType::Char,
            "invalid numeric conversion",
        ),
    ] {
        let mut invalid = module.clone();
        let function = &mut invalid.functions[0];
        let dst = invalid_operation.output().unwrap();
        function.temps.push(MirTemp { ty: dst.ty });
        function
            .semantic
            .registers
            .insert(dst.temp.index(), Ty::builtin(result_type));
        function.effects = function.effects.union(invalid_operation.effects());
        let block = &mut function.blocks[0];
        block.instructions.push(invalid_operation);
        block.instruction_spans.push(Default::default());
        block.instruction_scopes.push(0);
        let error = verify_mir(invalid, &Default::default())
            .expect_err("character arithmetic or conversion was admitted");
        assert_eq!(error.instruction, Some(2), "{error:?}");
        assert_eq!(
            error.kind,
            MirVerificationErrorKind::Contract(ContractError::InvalidOperation { reason })
        );
    }
    // A valid scalar in the wrong physical domain must also reject in memory.
    module.functions[0].blocks[0].instructions[0] = Instruction::LoadConst {
        dst: character,
        constant: Constant::I64(65),
    };
    let error = verify_mir(module, &Default::default())
        .expect_err("numeric constant was admitted to a character temporary");
    assert_eq!(error.instruction, Some(0), "{error:?}");
    assert_eq!(
        error.kind,
        MirVerificationErrorKind::Contract(ContractError::TypeMismatch {
            context: "constant destination",
            expected: ValueType::I64,
            found: ValueType::Char,
        })
    );
}

#[test]
fn static_imports_require_exact_supplier_and_initializer_contracts() {
    let mut owner = module("owner");
    let root = DefinitionId::root(owner.identity.clone()).unwrap();
    let contract = StaticContract {
        declaration: root.child(DefinitionKind::Static, "state", 0).unwrap(),
        supplier: owner.identity.clone(),
        name: "state".into(),
        ty: Ty::builtin(BuiltinType::Unit),
        mutable: false,
        visibility: Visibility::Public,
    };
    owner.functions[0].instance.declaration = contract.declaration.clone();
    owner.functions[0].semantic.result = Some(contract.ty.clone());
    owner.module_slots.push(StaticDescriptor {
        contract: contract.clone(),
        initializer: InstanceId::new(0),
    });
    owner.abi.public_items.push(PublicItem::Static(contract));
    let mut importer = module("importer");
    importer.dependencies.push(owner.identity.clone());
    importer.module_slots = owner.module_slots.clone();
    owner.dependencies.push(importer.identity.clone());
    verify_mir(owner.clone(), &Default::default()).unwrap();
    let mut forged = importer.clone();
    let function = &mut forged.functions[0];
    let call = Instruction::Call {
        dst: OperationResult::DiscardUnit,
        callee: CallTarget::SourceFunction(Box::new(SourceFunctionContract {
            declaration: owner.functions[0].instance.declaration.clone(),
            arguments: vec![],
            params: vec![],
            return_type: ValueType::Unit,
        })),
        args: Default::default(),
    };
    function.effects = call.effects();
    let block = &mut function.blocks[0];
    block.instructions.push(call);
    block.instruction_spans.push(Default::default());
    block.instruction_scopes.push(0);
    // A partial module already knows this is a hidden initializer.
    let err = verify_mir(forged, &Default::default()).unwrap_err();
    assert!(
        matches!(err.kind, MirVerificationErrorKind::InvalidModuleSlot),
        "{err:?}"
    );
    let modules = vec![owner, importer];
    verify_modules(modules.clone()).unwrap();
    for mutation in 0..4 {
        let mut invalid = modules.clone();
        match mutation {
            0 => invalid[0].module_slots[0].initializer = InstanceId::new(999),
            1 => invalid[0].functions[0].semantic.result = None,
            2 => invalid[1].dependencies.clear(),
            _ => invalid[1].module_slots[0].contract.mutable = true,
        }
        let error = verify_modules(invalid).unwrap_err();
        assert!(
            matches!(error.kind, ProgramErrorKind::InvalidGraph),
            "{mutation}: {error:?}"
        );
    }
}

#[test]
fn program_admission_rejects_out_of_bounds_control_flow() {
    let mut later = module("root");
    verify_modules(vec![later.clone()]).unwrap();
    let invalid = BlockId::new(999);
    later.functions[0].blocks[0].terminator = Some(Terminator::Jump(invalid));

    // Each copy is locally valid. Binding the second copy must fail before
    // the verifier can report the invalid block in the following module.
    let earlier = module("earlier");
    let patch = MirProgram {
        root: later.identity.clone(),
        modules: vec![earlier.clone(), earlier.clone(), later.clone()],
        exports: Default::default(),
        interface_views: Default::default(),
        overflow: Default::default(),
        update_evidence: Default::default(),
    };
    let error = MirChanges::compile(patch, &Default::default(), &Default::default()).unwrap_err();
    assert_eq!(*error.module, earlier.identity);
    assert!(matches!(error.kind, ProgramErrorKind::InvalidGraph));

    assert!(matches!(
        verify_modules(vec![later]).unwrap_err().kind,
        ProgramErrorKind::Verification(error)
            if error.kind == MirVerificationErrorKind::InvalidBlock(invalid)
    ));
}

#[test]
fn source_free_array_elements_require_exact_host_identity_in_consumer_closure() {
    let cancel = Default::default();
    let mut entry = module("entry");
    let mut provider = module("host-provider");
    let mut consumer = module("array-element");
    let mut facade = module("facade");
    entry.dependencies = vec![consumer.identity.clone(), provider.identity.clone()];
    consumer.dependencies.push(facade.identity.clone());
    facade.dependencies.push(provider.identity.clone());
    let root = DefinitionId::root(provider.identity.clone()).unwrap();
    let host = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let structure = root.child(DefinitionKind::Struct, "Player", 0).unwrap();
    let definition = TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::Opaque,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    consumer.external_types.push(TypeDeclaration {
        declaration: host.clone(),
        definition: definition.clone(),
    });
    provider.abi.public_items.push(PublicItem::Type(definition));
    let array = |declaration| Instruction::MakeArray {
        dst: MirValue {
            temp: TempId::new(0),
            ty: ValueType::HeapObject,
        },
        element: Ty::host(declaration),
        elements: Default::default(),
    };
    let function = &mut consumer.functions[0];
    function.temps.push(MirTemp {
        ty: ValueType::HeapObject,
    });
    function
        .semantic
        .registers
        .insert(0, Ty::array(Box::new(Ty::host(host.clone()))));
    function.effects = array(host.clone()).effects();
    function.blocks[0].instructions.push(array(host.clone()));
    function.blocks[0]
        .instruction_spans
        .push(Default::default());
    function.blocks[0].instruction_scopes.push(0);
    let mut modules = vec![entry, provider, consumer, facade];
    let mut valid = program(modules.clone());
    let source = valid
        .update_evidence
        .publication
        .sources
        .iter_mut()
        .find(|source| source.declaration.module() == &modules[2].identity)
        .unwrap();
    source.inputs.push(CanonicalOperand::Declaration(host));
    verify_program(valid.clone(), &cancel).unwrap();

    // The program has an entry body, but a retained source input in the consumer
    // has no authority to name it. The executable inventory is unchanged.
    let source = valid
        .update_evidence
        .publication
        .sources
        .iter_mut()
        .find(|source| source.declaration.module() == &modules[2].identity)
        .unwrap();
    source.inputs[0] =
        CanonicalOperand::Declaration(modules[0].functions[0].instance.declaration.clone());
    assert!(matches!(
        verify_program(valid, &cancel),
        Err(error) if *error.module == modules[2].identity
            && matches!(error.kind, ProgramErrorKind::Updates(UpdateError::Identity(DefinitionReferenceError::InvalidContract)))
    ));

    // The provider is in the program, but only the entry module can reach it now.
    modules[3].dependencies.clear();
    verify_mir(modules[2].clone(), &cancel).unwrap();
    assert!(matches!(
        verify_modules(modules.clone()),
        Err(error) if *error.module == modules[2].identity
            && matches!(error.kind, ProgramErrorKind::Verification(ref cause)
                if cause.kind == MirVerificationErrorKind::InvalidInstance)
    ));
    let provider = modules[1].identity.clone();
    modules[3].dependencies.push(provider);

    modules[2].functions[0].blocks[0].instructions[0] = array(structure);
    let error = verify_modules(modules).expect_err("wrong-kind element was admitted");
    assert!(
        matches!(&error.kind,
            ProgramErrorKind::Verification(error) if error.instruction == Some(0) && error.kind ==
                MirVerificationErrorKind::Contract(ContractError::InvalidOperation { reason: "invalid array element type" })
        ),
        "{error:?}"
    );
}

fn host_field_modules() -> [MirModule; 2] {
    let mut consumer = module("field-consumer");
    let mut provider = module("field-provider");
    consumer.dependencies.push(provider.identity.clone());
    let player = DefinitionId::root(provider.identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let field = HostFieldRef::new(player.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let scalar = Ty::builtin(BuiltinType::I32);
    let definition = TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: vec![],
        bounds: vec![],
        variants: vec![],
        fields: ["hp", "mana"]
            .map(|name| FieldDef {
                host_policy: Some(HostFieldPolicy { readable: true }),
                visibility: Visibility::Public,
                name: name.into(),
                ty: scalar.clone(),
                mutable: true,
            })
            .to_vec(),
    };
    provider
        .abi
        .public_items
        .push(PublicItem::Type(definition.clone()));
    consumer.external_types.push(TypeDeclaration {
        declaration: player.clone(),
        definition,
    });

    let function = &mut consumer.functions[0];
    let host = Ty::host(player);
    let ty = ValueType::HostHandle;
    let local = LocalId::new(0);
    function.params.push(MirParameter {
        name: "arg0".into(),
        local,
        ty,
    });
    function.locals.push(MirLocal {
        name: "arg0".into(),
        ty,
    });
    function.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "arg0".into(),
        ty,
        is_parameter: true,
        mutable: false,
        span: Default::default(),
    });
    function.semantic.params.insert(0, host.clone());
    function.semantic.locals.insert(0, host.clone());
    let types = [host.clone(), host, scalar.clone(), scalar.clone(), scalar];
    let value = |index| MirValue {
        temp: TempId::new(index),
        ty: if index < 2 {
            ValueType::HostHandle
        } else {
            ValueType::I32
        },
    };
    function.temps = (0..types.len())
        .map(|index| MirTemp {
            ty: value(index).ty,
        })
        .collect();
    function.semantic.registers = types.into_iter().enumerate().collect();
    let receiver = value(1);
    let block = &mut function.blocks[0];
    block.instructions = vec![
        Instruction::LoadLocal {
            dst: value(0),
            local,
        },
        Instruction::Move {
            dst: receiver,
            src: value(0),
        },
        Instruction::LoadConst {
            dst: value(2),
            constant: Constant::I32(7),
        },
        Instruction::HostGetField {
            dst: value(3),
            receiver,
            field: field.clone(),
        },
        Instruction::HostGetField {
            dst: value(4),
            receiver,
            field: field.clone(),
        },
        Instruction::HostSetField {
            receiver,
            field,
            value: value(2),
        },
    ];
    block.instruction_spans = vec![Default::default(); block.instructions.len()];
    block.instruction_scopes = vec![0; block.instructions.len()];
    function.effects = block
        .instructions
        .iter()
        .fold(Default::default(), |effects, instruction| {
            effects.union(instruction.effects())
        });
    [consumer, provider]
}

#[test]
fn host_field_ops_require_exact_values_and_declared_access() {
    let [consumer, provider] = host_field_modules();
    let cancel = Default::default();
    verify_modules(vec![consumer.clone(), provider.clone()]).unwrap();
    let rejects = |bad, instruction, expected| {
        let error = verify_mir(bad, &cancel).unwrap_err();
        assert_eq!(error.instruction, Some(instruction));
        assert_eq!(error.kind, expected);
    };
    let wrong_value = MirVerificationErrorKind::Contract(ContractError::InvalidOperation {
        reason: "Host field value has incompatible semantic type",
    });
    // i8 and i32 share a physical slot tag, but both operation directions need i32.
    for (register, instruction) in [(3, 3), (2, 5)] {
        let mut bad = consumer.clone();
        bad.functions[0]
            .semantic
            .registers
            .insert(register, Ty::builtin(BuiltinType::I8));
        rejects(bad, instruction, wrong_value.clone());
    }
    let mut bad = consumer.clone();
    bad.external_types[0].definition.fields[0].visibility = Visibility::Private;
    rejects(bad, 3, MirVerificationErrorKind::InvalidField);
    let mut bad = consumer.clone();
    bad.external_types[0].definition.fields[0]
        .host_policy
        .as_mut()
        .unwrap()
        .readable = false;
    rejects(bad, 3, MirVerificationErrorKind::InvalidField);
    let mut bad = consumer.clone();
    bad.external_types[0].definition.fields[0].mutable = false;
    rejects(bad, 5, MirVerificationErrorKind::ReadOnlyField);

    let mut bad = consumer.clone();
    let owner = &consumer.external_types[0].declaration;
    let Instruction::HostGetField { field, .. } = &mut bad.functions[0].blocks[0].instructions[3]
    else {
        unreachable!()
    };
    *field = HostFieldRef::new(owner.child(DefinitionKind::Field, "missing", 0).unwrap()).unwrap();
    rejects(bad, 3, MirVerificationErrorKind::InvalidField);
    let mut bad = consumer.clone();
    let wrong_owner = owner
        .parent()
        .unwrap()
        .child(DefinitionKind::HostType, "Other", 0)
        .unwrap();
    let Instruction::HostGetField { field, .. } = &mut bad.functions[0].blocks[0].instructions[3]
    else {
        unreachable!()
    };
    *field = HostFieldRef::new(wrong_owner.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    rejects(bad, 3, MirVerificationErrorKind::InvalidHostInterface);

    // Shape alone cannot authorize a locally valid but forged provider schema.
    let mut bad = consumer;
    bad.external_types[0].definition.fields[1].mutable = false;
    verify_mir(bad.clone(), &cancel).unwrap();
    assert!(matches!(
        verify_modules(vec![bad, provider]).unwrap_err().kind,
        ProgramErrorKind::InvalidGraph
    ));
}

#[test]
fn host_array_projection_only_elides_an_in_bounds_read() {
    let cancel = Default::default();
    for index in [0, 1] {
        let [mut consumer, _] = host_field_modules();
        let function = &mut consumer.functions[0];
        let block = &mut function.blocks[0];
        let Instruction::Move { dst, src } = block.instructions[1] else {
            unreachable!()
        };
        let Instruction::LoadConst { dst: offset, .. } = block.instructions[2] else {
            unreachable!()
        };
        let array = MirValue {
            temp: TempId::new(function.temps.len()),
            ty: ValueType::HeapObject,
        };
        let element = function.semantic.registers[&src.temp.index()].clone();
        function.temps.push(MirTemp { ty: array.ty });
        function
            .semantic
            .registers
            .insert(array.temp.index(), Ty::array(Box::new(element.clone())));
        block.instructions.splice(
            1..3,
            [
                Instruction::MakeArray {
                    dst: array,
                    element,
                    elements: [src].into_iter().collect(),
                },
                Instruction::LoadConst {
                    dst: offset,
                    constant: Constant::I32(index),
                },
                Instruction::ReadAggregateIndex {
                    dst,
                    base: array,
                    index: offset,
                },
            ],
        );
        block.instruction_spans.push(Default::default());
        block.instruction_scopes.push(0);
        function.effects = block
            .instructions
            .iter()
            .fold(Default::default(), |effects, op| {
                effects.union(op.effects())
            });

        let module = verify_mir(consumer, &cancel).unwrap();
        let optimized = optimize(module, Default::default(), &Default::default(), &cancel).unwrap();
        let ops = &optimized.module.functions[0].blocks[0].instructions;
        assert_eq!(
            ops.iter()
                .any(|op| matches!(op, Instruction::MakeArray { .. })),
            index == 1
        );
        assert_eq!(
            ops.iter()
                .any(|op| matches!(op, Instruction::ReadAggregateIndex { .. })),
            index == 1
        );
        assert!(matches!(
            ops.as_slice(),
            [
                ..,
                Instruction::HostGetField { .. },
                Instruction::HostGetField { .. },
                Instruction::HostSetField { .. }
            ]
        ));
    }
}

#[test]
fn host_field_callbacks_survive_optimization_and_keep_exact_update_evidence() {
    let cancel = Default::default();
    let mut modules = host_field_modules().to_vec();
    let update_evidence = evidence(&mut modules).unwrap();
    let mut program = MirProgram {
        interface_views: Default::default(),
        overflow: Default::default(),
        root: modules[0].identity.clone(),
        modules,
        exports: Default::default(),
        update_evidence,
    };
    verify_program(program.clone(), &cancel).unwrap();
    let options = Default::default();
    let serial = optimize_program(program.clone(), &options, &cancel).unwrap();
    let parallel = link_program(
        MirProgram {
            overflow: program.overflow,
            root: program.root.clone(),
            modules: program.modules.clone(),
            interface_views: program.interface_views.clone(),
            exports: program.exports.clone(),
            update_evidence: program.update_evidence.publication.clone(),
        },
        Some(&options),
        Some(program.update_evidence.listings.clone()),
        NonZeroUsize::new(4).unwrap(),
        &cancel,
    )
    .unwrap();
    assert_eq!(parallel.update_evidence(), serial.update_evidence());
    assert_eq!(
        parallel.render(&cancel).unwrap(),
        serial.render(&cancel).unwrap()
    );
    let consumer = &program.modules[0];
    let owner = &consumer.external_types[0].declaration;
    let hp = owner.child(DefinitionKind::Field, "hp", 0).unwrap();
    let mana = owner.child(DefinitionKind::Field, "mana", 0).unwrap();
    let (ordinal, body) = program
        .update_evidence
        .publication
        .bodies
        .iter()
        .enumerate()
        .find(|(_, body)| body.requirement.origin == consumer.functions[0].instance)
        .unwrap();
    assert_eq!(
        body.requirement.calls,
        [CallRequirement::Unknown(UnknownReason::NativeReentry)]
    );
    assert_eq!(
        program.update_evidence.listings[ordinal]
            .iter()
            .filter(|instruction| {
                instruction
                    .operands
                    .contains(&CanonicalOperand::Declaration(hp.clone()))
            })
            .count(),
        3
    );

    let mut rebound = program.clone();
    rebound.update_evidence.publication.bodies[ordinal]
        .requirement
        .calls
        .insert(0, CallRequirement::Unknown(UnknownReason::FunctionValue));
    assert!(matches!(
        verify_program(rebound, &cancel).unwrap_err().kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));

    let module = verify_mir(consumer.clone(), &cancel).unwrap();
    let optimized = optimize(module, program.overflow, &Default::default(), &cancel).unwrap();
    let function = &optimized.module.functions[0];
    let instructions = &function.blocks[0].instructions;
    let [
        Instruction::LoadLocal { dst: loaded, .. },
        Instruction::LoadConst {
            dst: input,
            constant: Constant::I32(7),
        },
        Instruction::HostGetField {
            receiver: first,
            field: a,
            ..
        },
        Instruction::HostGetField {
            receiver: second,
            field: b,
            ..
        },
        Instruction::HostSetField {
            receiver: last,
            field: c,
            value,
        },
    ] = instructions.as_slice()
    else {
        panic!("expected two gets and a set after copy propagation: {instructions:?}");
    };
    assert_eq!([first, second, last], [loaded; 3]);
    assert_eq!(input, value);
    assert_eq!([a.field(), b.field(), c.field()], [&hp; 3]);
    let facts = optimized
        .module
        .analysis(function.id)
        .unwrap()
        .block(function.entry)
        .unwrap();
    for index in 2..=4 {
        let point = facts.instruction(index).unwrap();
        assert_eq!(point.safepoint(), SafepointKind::Runtime);
        assert!(point.live().contains_temp(loaded.temp));
        assert!(point.live().contains_temp(input.temp));
        assert!(point.roots().contains_temp(loaded.temp));
        assert!(!point.roots().contains_temp(input.temp));
    }

    // Another valid field has the same type and access, but not the same identity.
    let Instruction::HostSetField { field, .. } =
        &mut program.modules[0].functions[0].blocks[0].instructions[5]
    else {
        unreachable!()
    };
    *field = HostFieldRef::new(mana).unwrap();
    verify_mir(program.modules[0].clone(), &cancel).unwrap();
    assert!(matches!(
        verify_program(program, &cancel).unwrap_err().kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));
}

#[test]
fn independent_modules_retain_sparse_points_without_a_shared_analysis_budget() {
    let mut modules = (0..24)
        .map(|index| {
            let mut module = module(&format!("member{index}"));
            let function = &mut module.functions[0];
            // Keep the frame within the canonical layout byte limit. Grow the
            // analysis matrix with stores, which add points but no SSA definitions.
            function.temps = vec![
                MirTemp {
                    ty: ValueType::Unit
                };
                511
            ];
            function.locals.push(MirLocal {
                name: "sink".into(),
                ty: ValueType::Unit,
            });
            let unit = Ty::builtin(BuiltinType::Unit);
            function.semantic.locals.insert(0, unit.clone());
            function.semantic.registers.insert(0, unit);
            let value = MirValue {
                temp: TempId::new(0),
                ty: ValueType::Unit,
            };
            let store = Instruction::StoreLocal {
                local: LocalId::new(0),
                src: value,
            };
            function.effects = store.effects();
            let block = &mut function.blocks[0];
            block.instructions.push(Instruction::LoadConst {
                dst: value,
                constant: Constant::Unit,
            });
            block.instructions.resize(16_384, store);
            block.instruction_spans = vec![Default::default(); block.instructions.len()];
            block.instruction_scopes = vec![0; block.instructions.len()];
            module
        })
        .collect::<Vec<_>>();
    verify_modules(vec![modules[0].clone()]).unwrap();
    modules[0].dependencies = modules
        .iter()
        .skip(1)
        .map(|module| module.identity.clone())
        .collect();
    let program = verify_modules(modules).unwrap();
    assert_eq!(program.modules().len(), 24);
    for module in program.modules() {
        let point = module
            .analysis(InstanceId::new(0))
            .unwrap()
            .block(BlockId::new(0))
            .unwrap()
            .instruction(16_383)
            .unwrap();
        assert_eq!(point.logical_offset(), 16_383);
        assert_eq!(point.live().temps().collect::<Vec<_>>(), [TempId::new(0)]);
        assert_eq!(point.roots().temps().next(), None);
    }
}

#[test]
fn visibility_resumes_pending_siblings_and_stops_at_unrelated_owners() {
    let mut modules = ["a", "b", "c", "d", "e", "other"].map(module);
    modules[0].dependencies = vec![modules[1].identity.clone(), modules[2].identity.clone()];
    modules[1].dependencies = vec![modules[0].identity.clone(), modules[3].identity.clone()];
    modules[2].dependencies = vec![modules[4].identity.clone()];
    let indices = modules
        .iter()
        .enumerate()
        .map(|(i, m)| (m.identity.clone(), i))
        .collect();
    let refs = modules.each_ref();
    let cancel = Default::default();
    let scope = DependencyScope::new(0, false, &refs, &indices, &cancel);
    assert!(scope.contains(1));
    assert!(scope.contains(3));
    assert!(scope.contains(4));
    assert!(!scope.contains(5));
    assert_eq!(scope.modules().count(), 5);
}
