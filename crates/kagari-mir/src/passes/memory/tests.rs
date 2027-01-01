mod aliases;

use super::{Layouts, PassStatistics, Work, apply};
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{
        BasicBlock, MirCarrier, MirFunction, MirModule, MirTemp, dominance::BlockDominance,
    },
    ids::{BlockId, InstanceId, TempId},
    instruction::{
        AggregateFieldRef, CallTarget, Constant, Instruction as I, MirValue, OperationResult,
        Reuse, StructFieldInit, Terminator,
    },
    passes::{constants, cse},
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
    declarations::{FieldDef, TypeDeclaration, TypeDef, TypeDefKind},
    exec_types::ConcreteFunctionIdentity,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    operations::BinaryOp,
    slots::SemanticSlots,
};
use kagari_types::{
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
    let (module, statistics, _) = transform_with_dominance(module);
    (module, statistics)
}

fn transform_with_dominance(
    module: MirModule,
) -> (MirModule, PassStatistics, Option<BlockDominance>) {
    let cancel = CancellationToken::default();
    let mut module = verify_mir(module, &cancel).unwrap().into_unverified();
    let mut statistics = PassStatistics::default();
    let mut work = Work::checked(&cancel, true);
    let layouts = Layouts::new(&module.structures, &module.enumerations, &mut work).unwrap();
    let dominance = apply(
        &mut module.functions[0],
        &layouts,
        &mut statistics,
        &mut work,
    )
    .unwrap();
    (
        verify_mir(module, &cancel).unwrap().into_unverified(),
        statistics,
        dominance,
    )
}

#[test]
fn field_forwarding_requires_the_same_value_on_every_arm_and_backedge() {
    let dependency = ModuleIdentity::single_file("memory-types");
    let owner = nominal(
        ModuleIdentity::single_file("memory"),
        DefinitionKind::Struct,
        "Counter",
    );
    let field = |slot| AggregateFieldRef {
        owner: owner.clone(),
        slot,
    };
    let read = |dst, slot| I::ReadAggregateField {
        dst: int(dst),
        base: object(2),
        field: field(slot),
    };
    let write = |base, slot, src| I::WriteAggregateField {
        base: object(base),
        field: field(slot),
        value: int(src),
    };
    let make = |dst| I::MakeStruct {
        dst: object(dst),
        structure: owner.clone(),
        fields: [1, 0]
            .into_iter()
            .map(|slot| StructFieldInit {
                slot,
                value: int(slot),
            })
            .collect(),
    };
    let cond = value(4, ValueType::Bool);
    let join = Terminator::Jump(BlockId::new(3));
    let blocks = vec![
        block(
            vec![
                literal(0, 10),
                literal(1, 20),
                make(2),
                I::Move {
                    dst: object(3),
                    src: object(2),
                },
                I::LoadConst {
                    dst: cond,
                    constant: Constant::Bool(true),
                },
                read(5, 0),
                read(6, 0),
            ],
            Terminator::Branch {
                cond,
                then_block: BlockId::new(1),
                else_block: BlockId::new(2),
            },
        ),
        block(vec![write(3, 0, 1)], join.clone()),
        block(vec![], join),
        block(vec![read(7, 0)], Terminator::Return(Some(int(7)))),
    ];
    let span = blocks[0].instruction_spans[6];
    let scalar = Ty::builtin(BuiltinType::I32);
    let mut types = vec![scalar.clone(); 8];
    types[2] = Ty::structure(owner.clone());
    types[3] = types[2].clone();
    types[4] = Ty::builtin(BuiltinType::Bool);
    let mut module = module(blocks, types, dependency);
    let names = ["count", "next"];
    module.structures.push(StructLayout {
        is_value: false,
        declaration: owner.declaration.clone(),
        arguments: vec![],
        fields: names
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
            .into(),
    });
    module.abi.private_types.push(TypeDeclaration {
        declaration: owner.declaration.clone(),
        definition: TypeDef {
            name: "Counter".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: names
                .map(|name| FieldDef {
                    name: name.into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    visibility: Visibility::Public,
                    mutable: true,
                    host_policy: None,
                })
                .into(),
            variants: vec![],
        },
    });
    let mut clean = module.clone();
    clean.functions[0].blocks[1] = block(vec![], Terminator::Jump(BlockId::new(3)));
    let (clean, _) = transform(clean);
    assert!(
        matches!(clean.functions[0].blocks[3].instructions[0], I::Move { dst, src } if dst == int(7) && src == int(5))
    );

    let mut loop_input = module.clone();
    let blocks = &mut loop_input.functions[0].blocks;
    blocks[0].terminator = Some(Terminator::Jump(BlockId::new(3)));
    blocks[3].terminator = Some(Terminator::Branch {
        cond,
        then_block: BlockId::new(1),
        else_block: BlockId::new(2),
    });
    blocks[2].terminator = Some(Terminator::Return(Some(int(7))));
    // With no alias, swap the two fields across the backedge. Initializers
    // arrive in reverse order, so both entry and backedge values matter.
    let mut private = loop_input.clone();
    let blocks = &mut private.functions[0].blocks;
    let entry = &mut blocks[0];
    for i in [6, 3] {
        entry.instructions.remove(i);
        entry.instruction_spans.remove(i);
        entry.instruction_scopes.remove(i);
    }
    blocks[1] = block(
        vec![write(2, 0, 6), write(2, 1, 7)],
        Terminator::Jump(BlockId::new(3)),
    );
    blocks[3] = block(
        vec![read(7, 0), read(6, 1)],
        blocks[3].terminator.clone().unwrap(),
    );
    let mut observed = private.clone();
    observed.functions[0].debug.statement_spans =
        vec![observed.functions[0].blocks[0].instruction_spans[2]];
    let (observed, _) = transform(observed);
    assert!(matches!(
        observed.functions[0].blocks[0].instructions[2],
        I::MakeStruct { .. }
    ));
    let mut skipped = private.clone();
    // Two sites in one block make the second insertion shift by one.
    let entry = &mut skipped.functions[0].blocks[0];
    let mut ops = entry.instructions.clone();
    ops.extend([make(3), write(3, 1, 0)]);
    *entry = block(ops, Terminator::Jump(BlockId::new(3)));
    skipped.functions[0]
        .blocks
        .push(block(vec![], Terminator::Jump(BlockId::new(2))));
    let (after, _) = transform(skipped.clone());
    let restored = &after.functions[0];
    let original = &skipped.functions[0];
    assert!(restored.locals.is_empty());
    assert_eq!(restored.semantic, original.semantic);
    for (after, before) in restored.blocks.iter().zip(&original.blocks) {
        assert_eq!(after.instruction_spans, before.instruction_spans);
        assert_eq!(after.instruction_scopes, before.instruction_scopes);
    }
    let blocks = &restored.blocks;
    assert!(matches!(blocks[0].instructions[2], I::MakeStruct { .. }));
    assert!(matches!(
        blocks[0].instructions[..],
        [.., I::MakeStruct { dst, .. }, I::WriteAggregateField { base, .. }]
        if dst == object(3) && base == dst
    ));
    assert!(matches!(
        blocks[1].instructions[..],
        [I::WriteAggregateField { .. }, I::WriteAggregateField { .. }]
    ));
    let (promoted, _) = transform(private);
    let body = &promoted.functions[0];
    assert!(body.locals.is_empty());
    assert!(body.semantic.locals.is_empty());
    assert_eq!(body.blocks[0].edge_arguments[0], [int(0), int(1)]);
    let [carried, next] = body.blocks[3].parameters[..] else {
        panic!("missing loop fields");
    };
    assert_eq!(body.blocks[1].edge_arguments[0], [next, carried]);
    assert!(
        matches!(body.blocks[2].terminator,Some(Terminator::Return(Some(value))) if value==carried)
    );
    assert!(
        body.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .all(|op| !matches!(
                op,
                I::MakeStruct { .. } | I::ReadAggregateField { .. } | I::WriteAggregateField { .. }
            ))
    );
    let (loop_output, _) = transform(loop_input);
    assert!(
        matches!(loop_output.functions[0].blocks[3].instructions[0], I::ReadAggregateField { dst, .. } if dst == int(7))
    );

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
        is_value: false,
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
fn reuses_only_successful_checked_results_and_kills_just_the_written_field() {
    let mut input = struct_module();
    let function = &mut input.functions[0];
    let entry = &mut function.blocks[0];
    let I::ReadAggregateField { field, .. } = entry.instructions[4].clone() else {
        unreachable!()
    };
    let mut ops = entry.instructions.clone();
    let right = AggregateFieldRef {
        slot: 1,
        ..field.clone()
    };
    ops.extend([
        I::WriteAggregateField {
            base: object(3),
            field: right.clone(),
            value: int(1),
        },
        I::ReadAggregateField {
            dst: int(5),
            base: object(3),
            field,
        },
        I::Binary {
            dst: int(6),
            op: BinaryOp::Div,
            lhs: int(1),
            rhs: int(0),
        },
        I::Binary {
            dst: int(7),
            op: BinaryOp::Div,
            lhs: int(0),
            rhs: int(1),
        },
        I::ReadAggregateField {
            dst: int(8),
            base: object(3),
            field: right,
        },
    ]);
    for index in 5..=8 {
        function.temps.push(MirTemp { ty: ValueType::I32 });
        function
            .semantic
            .registers
            .insert(index, Ty::builtin(BuiltinType::I32));
    }
    function.effects = function.effects.union(ops[5].effects());
    *entry = block(ops, Terminator::Return(Some(int(8))));
    let (mut output, _, dominance) = transform_with_dominance(input);
    assert!(dominance.is_none(), "single block needs no dominance tree");
    let cancel = CancellationToken::default();
    let mut work = Work::checked(&cancel, true);
    cse::apply(&mut output.functions[0], dominance, &mut work).unwrap();
    let output = verify_mir(output, &cancel).unwrap();
    let entry = &output.functions[0].blocks[0];
    let body = &entry.instructions;
    assert!(matches!(
        body[2],
        I::Binary {
            op: BinaryOp::Div,
            ..
        }
    ));
    assert_eq!(entry.instruction_spans[2], Span::new(2, 3));
    let checked = body[2].legality();
    assert_eq!(checked.reuse, Reuse::Checked);
    assert!(!checked.delete_if_unused && !checked.speculate);
    assert!(matches!(body[4], I::ReadAggregateField { .. }));
    assert!(matches!(body[5], I::WriteAggregateField { .. }));
    assert!(matches!(body[6], I::Move { src, .. } if src == int(4)));
    assert!(matches!(
        body[7],
        I::Binary {
            op: BinaryOp::Div,
            ..
        }
    ));
    assert!(matches!(body[8], I::Move { src, .. } if src == int(2)));
    assert!(body[8].legality().delete_if_unused && body[8].legality().speculate);
    assert!(matches!(body[9], I::Move { dst, src } if dst == int(8) && src == int(1)));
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

fn consecutive_variant_tests() -> (MirModule, MirModule) {
    let mut raw = enum_match_module();
    let function = &mut raw.functions[0];
    let entry = &mut function.blocks[0];
    let mut test = entry.instructions.pop().unwrap();
    let I::TestEnumVariant { value: first, .. } = &mut test else {
        panic!("missing first test")
    };
    *first = object(5);
    entry.instructions.push(I::Move {
        dst: object(5),
        src: object(2),
    });
    entry.instructions.push(test.clone());
    entry.instruction_spans.push(Span::new(5, 6));
    entry.instruction_scopes.push(0);
    let flag = value(7, ValueType::Bool);
    function.temps.push(MirTemp { ty: flag.ty });
    function
        .semantic
        .registers
        .insert(7, Ty::builtin(BuiltinType::Bool));
    let I::TestEnumVariant { dst, variant, .. } = &mut test else {
        panic!("missing second test")
    };
    *dst = flag;
    *variant = 1;
    let payload = function.blocks.pop().unwrap();
    function.blocks.push(block(
        vec![test],
        Terminator::Branch {
            cond: flag,
            then_block: BlockId::new(3),
            else_block: BlockId::new(1),
        },
    ));
    function.blocks.push(payload);
    let mut triple = raw.clone();
    let layout = &mut triple.enumerations[0];
    layout.variants.push(EnumVariantLayout {
        shape: Default::default(),
        declaration: layout
            .declaration
            .child(DefinitionKind::Variant, "C", 0)
            .unwrap(),
        payload: vec![],
    });
    (raw, triple)
}

#[test]
fn only_an_exhaustive_pair_can_skip_the_next_variant_test_on_a_miss() {
    let (pair, triple) = consecutive_variant_tests();
    let (pair, _) = transform(pair);
    let blocks = &pair.functions[0].blocks;
    assert!(matches!(
        blocks[0].instructions[4],
        I::TestEnumVariant { .. }
    ));
    assert!(matches!(blocks[2].terminator, Some(Terminator::Jump(id)) if id == BlockId::new(3)));
    let (triple, _) = transform(triple);
    let blocks = &triple.functions[0].blocks;
    assert!(matches!(
        blocks[2].instructions[0],
        I::TestEnumVariant { .. }
    ));
    assert!(matches!(
        blocks[2].terminator,
        Some(Terminator::Branch { .. })
    ));
}

#[test]
fn cse_matches_fresh_dominance_with_and_without_a_removed_edge() {
    let (pair, triple) = consecutive_variant_tests();
    let cancel = CancellationToken::default();
    let mut work = Work::checked(&cancel, true);
    for (mut input, fold) in [(pair, true), (triple, false)] {
        let function = &mut input.functions[0];
        let id = BlockId::new;
        // Block 4 dominates the join at 1 only after the second test loses edge 2 -> 1.
        function.blocks[0].terminator = Some(Terminator::Branch {
            cond: value(4, ValueType::Bool),
            then_block: id(4),
            else_block: id(2),
        });
        function
            .blocks
            .push(block(vec![literal(6, 42)], Terminator::Jump(id(1))));
        function.blocks[1] = block(
            vec![literal(8, 42), literal(9, 10)],
            Terminator::Return(Some(int(8))),
        );
        for index in [8, 9] {
            function.temps.push(MirTemp { ty: ValueType::I32 });
            function
                .semantic
                .registers
                .insert(index, Ty::builtin(BuiltinType::I32));
        }

        let (mut output, _, dominance) = transform_with_dominance(input);
        assert_eq!(dominance.is_some(), !fold);
        let mut fresh = output.clone();
        cse::apply(&mut fresh.functions[0], None, &mut work).unwrap();
        cse::apply(&mut output.functions[0], dominance, &mut work).unwrap();
        for module in [fresh, output] {
            let verified = verify_mir(module, &cancel).unwrap();
            let join = &verified.functions[0].blocks[1];
            assert!(matches!(join.instructions[1], I::Move { src, .. } if src == int(0)));
            let expected = if fold { int(6) } else { int(8) };
            assert!(matches!(join.terminator, Some(Terminator::Return(Some(v))) if v == expected));
        }
    }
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
fn a_variant_fact_survives_a_different_payload_but_not_a_different_tag_on_a_backedge() {
    let cancel = CancellationToken::default();
    for tag in [0, 1] {
        let mut raw = enum_module();
        let function = &mut raw.functions[0];
        let mut entry = function.blocks.pop().unwrap().instructions;
        let mut test = entry.pop().unwrap();
        let I::TestEnumVariant { value: tested, .. } = &mut test else {
            panic!("missing enum test")
        };
        *tested = object(5);
        entry.pop();
        let mut next = entry[2].clone();
        let I::MakeEnum {
            dst,
            variant,
            fields,
            ..
        } = &mut next
        else {
            panic!("missing enum constructor")
        };
        function.temps.push(function.temps[2].clone());
        function
            .semantic
            .registers
            .insert(7, function.semantic.registers[&2].clone());
        *dst = object(7);
        *variant = tag;
        fields.swap(0, 1);
        let mut start = block(entry, Terminator::Jump(BlockId::new(1)));
        start.edge_arguments[0].push(object(2));
        let mut header = block(
            vec![test],
            Terminator::Branch {
                cond: value(4, ValueType::Bool),
                then_block: BlockId::new(3),
                else_block: BlockId::new(2),
            },
        );
        header.parameters.push(object(5));
        let mut latch = block(vec![next], Terminator::Jump(BlockId::new(1)));
        latch.edge_arguments[0].push(object(7));
        function.blocks = vec![
            start,
            header,
            latch,
            block(vec![], Terminator::Return(Some(int(0)))),
        ];
        let mut raw = verify_mir(raw, &cancel).unwrap().into_unverified();
        let mut work = Work::checked(&cancel, true);
        constants::simplify(
            &mut raw.functions,
            &mut PassStatistics::default(),
            &mut work,
        )
        .unwrap();
        let module = verify_mir(raw, &cancel).unwrap();
        let blocks = &module.functions[0].blocks;
        assert!(matches!(blocks[2].instructions[0], I::MakeEnum { .. }));
        if tag == 1 {
            assert!(
                matches!(blocks[1].terminator, Some(Terminator::Jump(id)) if id == BlockId::new(2))
            );
        } else {
            assert!(matches!(
                blocks[1].terminator,
                Some(Terminator::Branch { .. })
            ));
            assert!(matches!(
                blocks[1].instructions[0],
                I::TestEnumVariant { .. }
            ));
        }
    }
}

#[test]
fn tuple_projection_uses_the_index_value_and_checks_even_ignored_fields() {
    let i32_ty = Ty::builtin(BuiltinType::I32);
    for first in [BuiltinType::I32, BuiltinType::I8] {
        let first_ty = Ty::builtin(first);
        let input = module(
            vec![block(
                vec![
                    literal(0, 1),
                    literal(1, 42),
                    I::MakeTuple {
                        dst: object(2),
                        elements: [int(0), int(1)].into_iter().collect(),
                    },
                    literal(3, 1),
                    I::ReadAggregateIndex {
                        dst: int(4),
                        base: object(2),
                        index: int(3),
                    },
                ],
                Terminator::Return(Some(int(4))),
            )],
            vec![
                first_ty.clone(),
                i32_ty.clone(),
                Ty::tuple(vec![first_ty, i32_ty.clone()]),
                i32_ty.clone(),
                i32_ty.clone(),
            ],
            ModuleIdentity::single_file("types"),
        );
        let (output, _) = transform(input);
        let code = &output.functions[0].blocks[0].instructions;
        if first == BuiltinType::I32 {
            assert!(!code.iter().any(|op| matches!(op, I::MakeTuple { .. })));
            assert!(matches!(code.last(), Some(I::Move {src,..}) if *src == int(1)));
        } else {
            assert!(matches!(code[2], I::MakeTuple { .. }));
            assert!(matches!(code.last(), Some(I::ReadAggregateIndex { .. })));
        }
    }
}
