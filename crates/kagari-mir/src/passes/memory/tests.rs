use super::{PassStatistics, Work, apply, forward_loads};
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{BasicBlock, MirFunction, MirModule, MirTemp},
    ids::{BlockId, InstanceId, TempId},
    instruction::{
        AggregateFieldRef, CallTarget, Constant, Instruction as I, MirValue, OperationResult,
        StructFieldInit, Terminator,
    },
    verify::{MirVerificationErrorKind, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    contracts::ContractError,
    declarations::host::HostFieldRef,
    exec_types::ConcreteFunctionIdentity,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    operations::BinaryOp,
    slots::SemanticSlots,
};
use kagari_types::{
    language::binding::result_declaration,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

fn value(index: usize, ty: ValueType) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty,
    }
}

fn int(index: usize) -> MirValue {
    value(index, ValueType::I32)
}

fn object(index: usize) -> MirValue {
    value(index, ValueType::HeapObject)
}

fn literal(dst: usize, number: i32) -> I {
    I::LoadConst {
        dst: int(dst),
        constant: Constant::I32(number),
    }
}

fn block(instructions: Vec<I>, terminator: Terminator) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: (0..instructions.len())
            .map(|i| Span::new(i, i + 1))
            .collect(),
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: Some(Span::new(20, 21)),
        terminator_scope: Some(0),
    }
}

fn nominal(owner: ModuleIdentity, kind: DefinitionKind, name: &str) -> NominalTy {
    NominalTy {
        declaration: DefinitionId::root(owner)
            .unwrap()
            .child(kind, name, 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    }
}

fn module(blocks: Vec<BasicBlock>, types: Vec<Ty>, dependency: ModuleIdentity) -> MirModule {
    let identity = ModuleIdentity::single_file("memory");
    let result = Ty::builtin(BuiltinType::I32);
    let function = MirFunction {
        carriers: Default::default(),
        id: InstanceId::new(0),
        instance: ConcreteFunctionIdentity {
            declaration: nominal(identity.clone(), DefinitionKind::Function, "sample").declaration,
            arguments: vec![],
            generated: None,
        },
        name: "sample".into(),
        params: vec![],
        return_type: ValueType::I32,
        locals: vec![],
        temps: types
            .iter()
            .map(|ty| MirTemp {
                ty: semantic_representation(ty),
            })
            .collect(),
        effects: blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .fold(Default::default(), |effects, instruction| {
                effects.union(instruction.effects())
            }),
        blocks,
        entry: BlockId::new(0),
        semantic: SemanticSlots {
            registers: types.into_iter().enumerate().collect(),
            result: Some(result),
            ..Default::default()
        },
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
    };
    MirModule {
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![dependency],
        structures: vec![],
        enumerations: vec![],
        identity,
        source_name: String::new(),
        module_slots: vec![],
        abi: Default::default(),
        functions: vec![function],
    }
}

fn transform(module: MirModule) -> (MirModule, PassStatistics) {
    let cancel = CancellationToken::default();
    let mut module = verify_mir(module, &cancel).unwrap().into_unverified();
    let mut statistics = PassStatistics::default();
    let mut work = Work {
        used: 0,
        limit: 10_000,
        cancel: &cancel,
    };
    apply(&mut module, &mut statistics, &mut work).unwrap();
    (
        verify_mir(module, &cancel).unwrap().into_unverified(),
        statistics,
    )
}

#[test]
fn field_forwarding_stays_inside_the_block_when_an_alias_writes_on_one_branch() {
    let dependency = ModuleIdentity::single_file("memory-types");
    let owner = nominal(dependency.clone(), DefinitionKind::Struct, "Counter");
    let field = AggregateFieldRef {
        owner: owner.clone(),
        slot: 0,
    };
    let read = |dst| I::ReadAggregateField {
        dst: int(dst),
        base: object(2),
        field: field.clone(),
    };
    let cond = value(4, ValueType::Bool);
    let join = Terminator::Jump(BlockId::new(3));
    let blocks = vec![
        block(
            vec![
                literal(0, 10),
                literal(1, 20),
                I::MakeStruct {
                    dst: object(2),
                    structure: owner.clone(),
                    fields: [StructFieldInit {
                        slot: 0,
                        value: int(0),
                    }]
                    .into_iter()
                    .collect(),
                },
                I::Move {
                    dst: object(3),
                    src: object(2),
                },
                I::LoadConst {
                    dst: cond,
                    constant: Constant::Bool(true),
                },
                read(5),
                read(6),
            ],
            Terminator::Branch {
                cond,
                then_block: BlockId::new(1),
                else_block: BlockId::new(2),
            },
        ),
        block(
            vec![I::WriteAggregateField {
                base: object(3),
                field: field.clone(),
                value: int(1),
            }],
            join.clone(),
        ),
        block(vec![], join),
        block(vec![read(7)], Terminator::Return(Some(int(7)))),
    ];
    let span = blocks[0].instruction_spans[6];
    let scalar = Ty::builtin(BuiltinType::I32);
    let structure = Ty::structure(owner.clone());
    let mut module = module(
        blocks,
        vec![
            scalar.clone(),
            scalar.clone(),
            structure.clone(),
            structure,
            Ty::builtin(BuiltinType::Bool),
            scalar.clone(),
            scalar.clone(),
            scalar.clone(),
        ],
        dependency,
    );
    module.structures.push(StructLayout {
        declaration: owner.declaration.clone(),
        arguments: vec![],
        fields: vec![StructFieldLayout {
            visibility: Visibility::Public,
            declaration: owner
                .declaration
                .child(DefinitionKind::Field, "count", 0)
                .unwrap(),
            name: "count".into(),
            ty: scalar,
            mutable: true,
        }],
    });
    let (module, _) = transform(module);
    let blocks = &module.functions[0].blocks;
    assert!(matches!(blocks[0].instructions[2], I::MakeStruct { .. }));
    assert!(
        matches!(blocks[0].instructions[5], I::ReadAggregateField { dst, .. } if dst == int(5))
    );
    assert!(
        matches!(blocks[0].instructions[6], I::Move { dst, src } if dst == int(6) && src == int(5))
    );
    assert_eq!(blocks[0].instruction_spans[6], span);
    assert!(
        matches!(blocks[1].instructions[0], I::WriteAggregateField { base, .. } if base == object(3))
    );
    assert!(
        matches!(blocks[3].instructions[0], I::ReadAggregateField { dst, base, .. }
        if dst == int(7) && base == object(2))
    );
}

fn struct_module() -> MirModule {
    let dependency = ModuleIdentity::single_file("memory-types");
    let mut owner = nominal(dependency.clone(), DefinitionKind::Struct, "Pair");
    let scalar = Ty::builtin(BuiltinType::I32);
    owner.arguments.push(scalar.clone());
    let entry = block(
        vec![
            literal(0, 10),
            literal(1, 2),
            I::Binary {
                dst: int(2),
                op: BinaryOp::Div,
                lhs: int(0),
                rhs: int(1),
            },
            I::MakeStruct {
                dst: object(3),
                structure: owner.clone(),
                fields: [
                    StructFieldInit {
                        slot: 1,
                        value: int(2),
                    },
                    StructFieldInit {
                        slot: 0,
                        value: int(0),
                    },
                ]
                .into_iter()
                .collect(),
            },
            I::ReadAggregateField {
                dst: int(4),
                base: object(3),
                field: AggregateFieldRef {
                    owner: owner.clone(),
                    slot: 0,
                },
            },
        ],
        Terminator::Return(Some(int(4))),
    );
    let mut types = vec![scalar.clone(); 5];
    types[3] = Ty::structure(owner.clone());
    let mut module = module(vec![entry], types, dependency);
    module.structures.push(StructLayout {
        declaration: owner.declaration.clone(),
        arguments: owner.arguments,
        fields: ["left", "right"]
            .into_iter()
            .map(|name| StructFieldLayout {
                visibility: Visibility::Public,
                declaration: owner
                    .declaration
                    .child(DefinitionKind::Field, name, 0)
                    .unwrap(),
                name: name.into(),
                ty: scalar.clone(),
                mutable: true,
            })
            .collect(),
    });
    module
}

#[test]
fn elides_an_unmutated_struct_by_slot_without_dropping_an_earlier_checked_initializer() {
    let mut input = struct_module();
    input.functions[0].debug.statement_spans = vec![Span::new(3, 4)];
    let (separate, _) = transform(input.clone());
    let entry = &separate.functions[0].blocks[0];
    assert!(matches!(entry.instructions[3], I::MakeStruct { .. }));
    assert_eq!(entry.instruction_spans[3], Span::new(3, 4));
    assert!(matches!(entry.instructions[4], I::Move { .. }));

    let entry = &mut input.functions[0].blocks[0];
    entry.instruction_spans[3] = entry.instruction_spans[4];
    input.functions[0].debug.statement_spans[0] = Span::new(4, 5);
    let (output, statistics) = transform(input);
    let entry = &output.functions[0].blocks[0];
    assert_eq!(entry.instructions.len(), 4);
    assert!(matches!(
        entry.instructions[2],
        I::Binary {
            op: BinaryOp::Div,
            ..
        }
    ));
    assert!(
        matches!(entry.instructions[3], I::Move { dst, src } if dst == int(4) && src == int(0))
    );
    assert_eq!(
        entry.instruction_spans[2..],
        [Span::new(2, 3), Span::new(4, 5)]
    );
    assert_eq!(entry.instruction_scopes, [0; 4]);
    assert_eq!(statistics.dead_operations_removed, 1);
}

#[test]
fn rejects_a_struct_projection_with_a_different_layout_application() {
    let mut input = struct_module();
    let mut other = input.structures[0].clone();
    other.arguments[0] = Ty::builtin(BuiltinType::Bool);
    let I::ReadAggregateField { field, .. } = &mut input.functions[0].blocks[0].instructions[4]
    else {
        panic!("fixture projection");
    };
    field.owner.arguments.clone_from(&other.arguments);
    input.structures.push(other);
    let error = verify_mir(input, &CancellationToken::default()).unwrap_err();
    assert_eq!(error.instruction, Some(4));
    assert_eq!(
        error.kind,
        MirVerificationErrorKind::Contract(ContractError::InvalidOperation {
            reason: "field base"
        })
    );
}

#[test]
fn array_forwarding_restarts_after_an_alias_write_host_field_access_or_call() {
    // This isolates invalidation from linking Host fields and callable contracts.
    let owner = nominal(
        ModuleIdentity::single_file("host"),
        DefinitionKind::HostType,
        "Player",
    );
    let field = HostFieldRef::new(
        owner
            .declaration
            .child(DefinitionKind::Field, "hp", 0)
            .unwrap(),
    )
    .unwrap();
    let receiver = value(10, ValueType::HostHandle);
    let get = |dst, index| I::ReadAggregateIndex {
        dst: int(dst),
        base: object(0),
        index: int(index),
    };
    let mut block = block(
        vec![
            get(5, 2),
            get(6, 3),
            get(7, 2),
            I::WriteAggregateIndex {
                base: object(1),
                index: int(3),
                value: int(4),
            },
            get(8, 2),
            I::HostGetField {
                dst: int(9),
                receiver,
                field: field.clone(),
            },
            get(11, 2),
            I::HostSetField {
                receiver,
                field,
                value: int(9),
            },
            get(14, 2),
            I::Call {
                dst: OperationResult::DiscardUnit,
                callee: CallTarget::Function(InstanceId::new(0)),
                args: Default::default(),
            },
            get(12, 2),
            get(13, 2),
        ],
        Terminator::Return(Some(int(13))),
    );
    let spans = block.instruction_spans.clone();
    let cancel = CancellationToken::default();
    let mut work = Work {
        used: 0,
        limit: 100,
        cancel: &cancel,
    };
    forward_loads(&mut block, &SemanticSlots::default(), &mut work).unwrap();
    for (index, dst, src) in [(2, 7, 5), (11, 13, 12)] {
        assert!(
            matches!(block.instructions[index], I::Move { dst: d, src: s } if d == int(dst) && s == int(src))
        );
    }
    for (position, dst) in [(0, 5), (1, 6), (4, 8), (6, 11), (8, 14), (10, 12)] {
        assert!(
            matches!(block.instructions[position], I::ReadAggregateIndex { dst: d, .. } if d == int(dst))
        );
    }
    assert!(matches!(
        block.instructions[3],
        I::WriteAggregateIndex { .. }
    ));
    assert!(matches!(block.instructions[5], I::HostGetField { .. }));
    assert!(matches!(block.instructions[7], I::HostSetField { .. }));
    assert!(matches!(block.instructions[9], I::Call { .. }));
    assert_eq!(block.instruction_spans, spans);
}

fn enum_module() -> MirModule {
    let dependency = ModuleIdentity::single_file("memory-types");
    let enumeration = nominal(dependency.clone(), DefinitionKind::Enum, "Choice");
    let scalar = Ty::builtin(BuiltinType::I32);
    let choice = Ty::enumeration(enumeration.clone());
    let entry = block(
        vec![
            literal(0, 10),
            literal(1, 20),
            I::MakeEnum {
                dst: object(2),
                enumeration: enumeration.clone(),
                variant: 1,
                fields: [int(0), int(1)].into_iter().collect(),
            },
            I::ReadEnumPayload {
                dst: int(3),
                value: object(2),
                enumeration: enumeration.clone(),
                variant: 1,
                index: 1,
            },
            I::TestEnumVariant {
                dst: value(4, ValueType::Bool),
                value: object(2),
                enumeration: enumeration.clone(),
                variant: 0,
            },
        ],
        Terminator::Return(Some(int(3))),
    );
    let mut module = module(
        vec![entry],
        vec![
            scalar.clone(),
            scalar.clone(),
            choice.clone(),
            scalar.clone(),
            Ty::builtin(BuiltinType::Bool),
            choice,
            scalar.clone(),
        ],
        dependency,
    );
    module.enumerations.push(EnumLayout {
        declaration: enumeration.declaration.clone(),
        arguments: vec![],
        variants: ["A", "B"]
            .into_iter()
            .map(|name| EnumVariantLayout {
                reports_failure: false,
                shape: Default::default(),
                declaration: enumeration
                    .declaration
                    .child(DefinitionKind::Variant, name, 0)
                    .unwrap(),
                payload: vec![scalar.clone(), scalar.clone()],
            })
            .collect(),
    });
    module
}

fn enum_match_module() -> MirModule {
    let mut module = enum_module();
    let blocks = &mut module.functions[0].blocks;
    let entry = &mut blocks[0];
    let projection = entry.instructions.remove(3);
    let span = entry.instruction_spans.remove(3);
    let scope = entry.instruction_scopes.remove(3);
    entry.terminator = Some(Terminator::Branch {
        cond: value(4, ValueType::Bool),
        then_block: BlockId::new(1),
        else_block: BlockId::new(2),
    });
    let mut payload = block(vec![projection], Terminator::Return(Some(int(3))));
    payload.instruction_spans[0] = span;
    payload.instruction_scopes[0] = scope;
    blocks.push(block(vec![], Terminator::Return(Some(int(0)))));
    blocks.push(payload);
    module
}

#[test]
fn elides_enum_with_a_payload_read_in_a_single_incoming_match_arm() {
    let mut input = enum_match_module();
    let entry = &mut input.functions[0].blocks[0];
    entry.instruction_spans[2] = entry.instruction_spans[3];
    let (module, statistics) = transform(input);
    let blocks = &module.functions[0].blocks;
    let entry = &blocks[0];
    assert_eq!(entry.instructions.len(), 3);
    assert!(
        matches!(entry.instructions[2], I::LoadConst { dst, constant: Constant::Bool(false) }
        if dst == value(4, ValueType::Bool))
    );
    assert!(
        matches!(blocks[2].instructions[0], I::Move { dst, src } if dst == int(3) && src == int(1))
    );
    assert_eq!(
        entry.instruction_spans,
        [Span::new(0, 1), Span::new(1, 2), Span::new(4, 5)]
    );
    assert_eq!(entry.instruction_scopes, [0; 3]);
    assert_eq!(entry.terminator_span, Some(Span::new(20, 21)));
    assert_eq!(blocks[2].instruction_spans, [Span::new(3, 4)]);
    assert_eq!(blocks[2].instruction_scopes, [0]);
    assert_eq!(statistics.dead_operations_removed, 1);
    assert_eq!(statistics.constants_folded, 1);
}

#[test]
fn an_enum_argument_on_the_second_edge_prevents_elision() {
    let mut input = enum_module();
    let function = &mut input.functions[0];
    let entry = &mut function.blocks[0];
    entry.terminator = Some(Terminator::Branch {
        cond: value(4, ValueType::Bool),
        then_block: BlockId::new(1),
        else_block: BlockId::new(2),
    });
    entry.edge_arguments[1].push(object(2));
    let mut other = block(
        vec![I::ReadEnumPayload {
            dst: int(6),
            value: object(5),
            enumeration: nominal(
                input.dependencies[0].clone(),
                DefinitionKind::Enum,
                "Choice",
            ),
            variant: 1,
            index: 0,
        }],
        Terminator::Return(Some(int(6))),
    );
    other.parameters.push(object(5));
    function
        .blocks
        .push(block(vec![], Terminator::Return(Some(int(3)))));
    function.blocks.push(other);
    let (module, statistics) = transform(input);
    let entry = &module.functions[0].blocks[0];
    assert_eq!(entry.edge_arguments[1], [object(2)]);
    assert!(matches!(entry.instructions[2], I::MakeEnum { dst, .. } if dst == object(2)));
    assert_eq!(statistics.dead_operations_removed, 0);
}

#[test]
fn keeps_enum_variant_traps_and_construction_before_a_call_barrier() {
    let mut mismatched = enum_module();
    let I::ReadEnumPayload { variant, .. } = &mut mismatched.functions[0].blocks[0].instructions[3]
    else {
        panic!("fixture projection");
    };
    *variant = 0;
    let (mismatched, _) = transform(mismatched);
    let body = &mismatched.functions[0].blocks[0].instructions;
    assert!(matches!(body[2], I::MakeEnum { .. }));
    assert!(matches!(body[3], I::ReadEnumPayload { variant: 0, .. }));

    let mut crossing = enum_match_module();
    let call = I::Call {
        dst: OperationResult::Value(int(6)),
        callee: CallTarget::Function(InstanceId::new(0)),
        args: Default::default(),
    };
    let function = &mut crossing.functions[0];
    function.effects = function.effects.union(call.effects());
    let entry = &mut function.blocks[0];
    entry.instructions.push(call);
    entry.instruction_spans.push(Span::new(10, 11));
    entry.instruction_scopes.push(0);
    let (crossing, _) = transform(crossing);
    let blocks = &crossing.functions[0].blocks;
    assert!(matches!(blocks[0].instructions[2], I::MakeEnum { .. }));
    assert!(matches!(
        blocks[0].instructions[3],
        I::TestEnumVariant { .. }
    ));
    assert!(matches!(blocks[0].instructions[4], I::Call { .. }));
    assert!(matches!(
        blocks[2].instructions[0],
        I::ReadEnumPayload { .. }
    ));
}

#[test]
fn keeps_the_admission_check_for_an_unprojected_narrow_payload() {
    let mut input = enum_module();
    let narrow = Ty::builtin(BuiltinType::I8);
    input.enumerations[0].variants[1].payload[0] = narrow.clone();
    input.functions[0].semantic.registers.insert(0, narrow);
    let (module, statistics) = transform(input);
    assert!(matches!(
        module.functions[0].blocks[0].instructions[2],
        I::MakeEnum { .. }
    ));
    assert_eq!(statistics.dead_operations_removed, 0);
}

#[test]
fn keeps_result_err_construction_that_records_a_failure_origin() {
    let declaration = result_declaration();
    let scalar = Ty::builtin(BuiltinType::I32);
    let enumeration = NominalTy {
        declaration: declaration.clone(),
        arguments: vec![scalar.clone(), scalar.clone()],
        associated_types: Default::default(),
    };
    let original = block(
        vec![
            literal(0, 42),
            I::MakeEnum {
                dst: object(1),
                enumeration: enumeration.clone(),
                variant: 1,
                fields: [int(0)].into_iter().collect(),
            },
            I::ReadEnumPayload {
                dst: int(2),
                value: object(1),
                enumeration: enumeration.clone(),
                variant: 1,
                index: 0,
            },
        ],
        Terminator::Return(Some(int(2))),
    );
    let mut input = module(
        vec![original],
        vec![
            scalar.clone(),
            Ty::enumeration(enumeration.clone()),
            scalar.clone(),
        ],
        declaration.module().clone(),
    );
    input.enumerations.push(EnumLayout {
        declaration: declaration.clone(),
        arguments: enumeration.arguments,
        variants: ["Ok", "Err"]
            .into_iter()
            .enumerate()
            .map(|(slot, name)| EnumVariantLayout {
                reports_failure: slot == 1,
                shape: Default::default(),
                declaration: declaration.child(DefinitionKind::Variant, name, 0).unwrap(),
                payload: vec![scalar.clone()],
            })
            .collect(),
    });
    let (output, statistics) = transform(input);
    let entry = &output.functions[0].blocks[0];
    assert!(matches!(
        entry.instructions[1],
        I::MakeEnum { variant: 1, .. }
    ));
    assert!(matches!(
        entry.instructions[2],
        I::ReadEnumPayload { variant: 1, .. }
    ));
    assert_eq!(entry.instruction_spans[1], Span::new(1, 2));
    assert_eq!(statistics.dead_operations_removed, 0);
}
