use super::simplify;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{CallTarget, Constant, Instruction, MirValue, OperationResult, Terminator},
    passes::{PassStatistics, Work},
    verify::{MirVerificationErrorKind, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    numeric_exec::NumericConversion,
    operations::BinaryOp,
    slots::SemanticSlots,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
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

fn load(dst: MirValue, constant: Constant) -> Instruction {
    Instruction::LoadConst { dst, constant }
}

fn block(instructions: Vec<Instruction>, terminator: Terminator) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: (0..instructions.len())
            .map(|index| Span::new(index * 2, index * 2 + 1))
            .collect(),
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: Some(Span::new(12, 13)),
        terminator_scope: Some(0),
    }
}

fn function(
    name: &str,
    index: usize,
    temps: &[Option<BuiltinType>],
    result: BuiltinType,
    blocks: Vec<BasicBlock>,
) -> MirFunction {
    let identity = ModuleIdentity::single_file("sccp");
    MirFunction {
        carriers: Default::default(),
        id: InstanceId::new(index),
        instance: ConcreteFunctionIdentity {
            declaration: DefinitionId::root(identity)
                .unwrap()
                .child(DefinitionKind::Function, name, 0)
                .unwrap(),
            generated: None,
            arguments: vec![],
        },
        name: name.into(),
        semantic: SemanticSlots {
            registers: temps
                .iter()
                .enumerate()
                .filter_map(|(index, ty)| Some((index, Ty::builtin((*ty)?))))
                .collect(),
            result: Some(Ty::builtin(result)),
            ..Default::default()
        },
        effects: blocks.iter().fold(Default::default(), |effects, block| {
            block
                .instructions
                .iter()
                .fold(effects, |effects, instruction| {
                    effects.union(instruction.effects())
                })
        }),
        blocks,
        entry: BlockId::new(0),
        params: vec![],
        locals: vec![],
        temps: temps
            .iter()
            .map(|ty| MirTemp {
                ty: ty.map_or(ValueType::HeapObject, builtin_representation),
            })
            .collect(),
        return_type: builtin_representation(result),
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
    }
}

fn module(functions: Vec<MirFunction>) -> MirModule {
    MirModule {
        identity: ModuleIdentity::single_file("sccp"),
        functions,
        source_name: String::new(),
        abi: Default::default(),
        module_slots: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        native_targets: vec![],
        external_types: vec![],
        interface_instances: vec![],
    }
}

fn run(module: MirModule, release: bool) -> (MirModule, PassStatistics) {
    let cancel = CancellationToken::default();
    let mut module = verify_mir(module, &cancel).unwrap().into_unverified();
    let mut work = Work::checked(&cancel, release, 1_000);
    let mut statistics = PassStatistics::default();
    simplify(&mut module.functions, &mut statistics, &mut work).unwrap();
    (
        verify_mir(module, &cancel).unwrap().into_unverified(),
        statistics,
    )
}

#[test]
fn same_target_arms_keep_their_arguments_and_calls_do_not_kill_ssa_facts() {
    let flag = value(0, ValueType::Bool);
    let target = BlockId::new(1);
    for opaque_flag in [false, true] {
        let mut instructions = vec![
            load(int(1), Constant::I32(17)),
            load(int(2), Constant::I32(42)),
        ];
        if !opaque_flag {
            instructions.push(load(flag, Constant::Bool(false)));
        }
        let call_result = if opaque_flag {
            flag
        } else {
            value(5, ValueType::Bool)
        };
        instructions.push(Instruction::Call {
            dst: OperationResult::Value(call_result),
            callee: CallTarget::Function(InstanceId::new(1)),
            args: Default::default(),
        });
        let mut entry = block(
            instructions,
            Terminator::Branch {
                cond: flag,
                then_block: target,
                else_block: target,
            },
        );
        entry.edge_arguments = [vec![int(1)], vec![int(2)]];
        let mut join = block(
            vec![Instruction::Move {
                dst: int(4),
                src: int(3),
            }],
            Terminator::Return(Some(int(4))),
        );
        join.parameters = vec![int(3)];
        let main = function(
            "main",
            0,
            &[
                Some(BuiltinType::Bool),
                Some(BuiltinType::I32),
                Some(BuiltinType::I32),
                Some(BuiltinType::I32),
                Some(BuiltinType::I32),
                Some(BuiltinType::Bool),
            ],
            BuiltinType::I32,
            vec![entry, join],
        );
        let callee = function(
            "callee",
            1,
            &[Some(BuiltinType::Bool)],
            BuiltinType::Bool,
            vec![block(
                vec![load(flag, Constant::Bool(true))],
                Terminator::Return(Some(flag)),
            )],
        );
        let (module, statistics) = run(module(vec![main, callee]), false);
        let blocks = &module.functions[0].blocks;
        assert!(
            matches!(blocks[0].instructions.last(), Some(Instruction::Call { dst: OperationResult::Value(dst), .. }) if *dst == call_result)
        );
        if opaque_flag {
            assert_eq!(statistics.branches_simplified, 0);
            assert!(matches!(
                blocks[0].terminator,
                Some(Terminator::Branch { .. })
            ));
            assert_eq!(blocks[0].edge_arguments, [vec![int(1)], vec![int(2)]]);
            assert!(matches!(
                blocks[1].instructions[0],
                Instruction::Move { .. }
            ));
        } else {
            assert_eq!(statistics.branches_simplified, 1);
            assert!(
                matches!(blocks[0].terminator, Some(Terminator::Jump(block)) if block == target)
            );
            assert_eq!(blocks[0].edge_arguments, [vec![int(2)], vec![]]);
            assert!(
                matches!(blocks[1].instructions[0], Instruction::LoadConst { dst, constant: Constant::I32(42) } if dst == int(4))
            );
        }
        assert_eq!(blocks[0].terminator_span, Some(Span::new(12, 13)));
        assert_eq!(blocks[0].terminator_scope, Some(0));
    }
}

#[test]
fn folded_casts_use_the_semantic_width_before_changing_carriers() {
    let result = value(2, ValueType::U64);
    let body = block(
        vec![
            load(int(0), Constant::I32(511)),
            Instruction::Convert {
                dst: int(1),
                src: int(0),
                conversion: NumericConversion {
                    source: BuiltinType::I32,
                    target: BuiltinType::I8,
                },
            },
            Instruction::Convert {
                dst: result,
                src: int(1),
                conversion: NumericConversion {
                    source: BuiltinType::I8,
                    target: BuiltinType::U64,
                },
            },
        ],
        Terminator::Return(Some(result)),
    );
    let main = function(
        "main",
        0,
        &[
            Some(BuiltinType::I32),
            Some(BuiltinType::I8),
            Some(BuiltinType::U64),
        ],
        BuiltinType::U64,
        vec![body],
    );
    let (module, _) = run(module(vec![main]), false);
    let block = &module.functions[0].blocks[0];
    assert!(matches!(
        block.instructions[1],
        Instruction::LoadConst {
            constant: Constant::I32(-1),
            ..
        }
    ));
    assert!(matches!(
        block.instructions[2],
        Instruction::LoadConst {
            constant: Constant::U64(u64::MAX),
            ..
        }
    ));
}

#[test]
fn a_backedge_revokes_a_provisional_constant_and_revisits_executable_arguments() {
    let flag = value(5, ValueType::Bool);
    let mut entry = block(
        vec![
            load(int(0), Constant::I32(0)),
            load(int(1), Constant::I32(1)),
            load(int(2), Constant::I32(42)),
        ],
        Terminator::Jump(BlockId::new(1)),
    );
    entry.edge_arguments[0] = vec![int(0), int(2)];
    let mut header = block(
        vec![Instruction::Binary {
            dst: flag,
            op: BinaryOp::Ge,
            lhs: int(0),
            rhs: int(3),
        }],
        Terminator::Branch {
            cond: flag,
            then_block: BlockId::new(2),
            else_block: BlockId::new(3),
        },
    );
    header.parameters = vec![int(3), int(4)];
    header.edge_arguments[0] = vec![int(3)];
    let mut latch = block(
        vec![Instruction::Binary {
            dst: int(7),
            op: BinaryOp::Add,
            lhs: int(6),
            rhs: int(1),
        }],
        Terminator::Jump(BlockId::new(1)),
    );
    latch.parameters = vec![int(6)];
    latch.edge_arguments[0] = vec![int(7), int(4)];
    let exit = block(
        vec![Instruction::Move {
            dst: int(8),
            src: int(4),
        }],
        Terminator::Return(Some(int(8))),
    );
    let mut types = [Some(BuiltinType::I32); 9];
    types[5] = Some(BuiltinType::Bool);
    let function = function(
        "main",
        0,
        &types,
        BuiltinType::I32,
        vec![entry, header, latch, exit],
    );
    let (module, statistics) = run(module(vec![function]), true);
    let blocks = &module.functions[0].blocks;
    assert_eq!(statistics.branches_simplified, 0);
    assert_eq!(statistics.constants_folded, 1);
    // The initial index and the inclusive bound share one SSA definition.
    // Only the comparison may consume its successor.
    assert!(matches!(blocks[0].instructions[0], Instruction::LoadConst {
        dst, constant: Constant::I32(0)
    } if dst == int(0)));
    assert_eq!(blocks[0].edge_arguments[0], [int(0), int(2)]);
    assert!(matches!(blocks[1].instructions.as_slice(), [
        Instruction::LoadConst { dst, constant: Constant::I32(1) },
        Instruction::Binary { op: BinaryOp::Lt, lhs, rhs, .. }
    ] if *lhs == int(3) && *rhs == *dst));
    assert_eq!(blocks[1].instruction_spans, [Span::new(0, 1); 2]);
    assert!(matches!(
        blocks[1].terminator,
        Some(Terminator::Branch { .. })
    ));
    assert!(matches!(
        blocks[2].instructions[0],
        Instruction::Binary {
            op: BinaryOp::Add,
            ..
        }
    ));
    assert!(
        matches!(blocks[3].instructions[0], Instruction::LoadConst { dst, constant: Constant::I32(42) } if dst == int(8))
    );
}

#[test]
fn a_dead_predecessor_does_not_poison_a_join_or_lose_its_construction_evidence() {
    let flag = value(0, ValueType::Bool);
    let closure = value(3, ValueType::HeapObject);
    let mut live = block(
        vec![load(int(1), Constant::I32(0))],
        Terminator::Jump(BlockId::new(3)),
    );
    live.edge_arguments[0] = vec![int(1)];
    let mut dead = block(
        vec![
            load(int(2), Constant::I32(9)),
            Instruction::MakeClosure {
                dst: closure,
                function: InstanceId::new(1),
                captures: [int(2)].into_iter().collect(),
            },
        ],
        Terminator::Jump(BlockId::new(3)),
    );
    dead.edge_arguments[0] = vec![int(2)];
    let mut join = block(
        vec![
            Instruction::Move {
                dst: int(5),
                src: int(4),
            },
            Instruction::Binary {
                dst: int(6),
                op: BinaryOp::Div,
                lhs: int(5),
                rhs: int(4),
            },
        ],
        Terminator::Return(Some(int(6))),
    );
    join.parameters = vec![int(4)];
    let entry = block(
        vec![load(flag, Constant::Bool(true))],
        Terminator::Branch {
            cond: flag,
            then_block: BlockId::new(1),
            else_block: BlockId::new(2),
        },
    );
    let mut types = [Some(BuiltinType::I32); 7];
    types[0] = Some(BuiltinType::Bool);
    types[3] = None;
    let mut main = function(
        "main",
        0,
        &types,
        BuiltinType::I32,
        vec![entry, live, dead, join],
    );
    main.semantic.registers.insert(
        closure.temp.index(),
        Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(Ty::builtin(BuiltinType::I32)),
        }),
    );
    let local = LocalId::new(0);
    let mut body = function(
        "closure",
        1,
        &[Some(BuiltinType::I32)],
        BuiltinType::I32,
        vec![block(
            vec![Instruction::LoadLocal { dst: int(0), local }],
            Terminator::Return(Some(int(0))),
        )],
    );
    body.instance = ConcreteFunctionIdentity {
        declaration: DefinitionId::root(ModuleIdentity::single_file("sccp")).unwrap(),
        generated: Some(
            GeneratedEntry::Closure {
                owner: main.instance.clone().into(),
                site: 0,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
        arguments: vec![],
    };
    body.params.push(MirParameter {
        name: "captured".into(),
        ty: ValueType::I32,
        local,
    });
    body.locals.push(MirLocal {
        name: "captured".into(),
        ty: ValueType::I32,
    });
    body.semantic
        .params
        .insert(0, Ty::builtin(BuiltinType::I32));
    body.semantic
        .locals
        .insert(0, Ty::builtin(BuiltinType::I32));
    body.debug.locals.push(MirLocalDebugInfo {
        name: "captured".into(),
        ty: ValueType::I32,
        local,
        is_parameter: true,
        span: Span::default(),
    });

    let (module, statistics) = run(module(vec![main, body]), false);
    let blocks = &module.functions[0].blocks;
    assert_eq!(blocks.len(), 4);
    assert_eq!(statistics.constants_folded, 1);
    assert_eq!(statistics.branches_simplified, 1);
    assert!(
        matches!(&blocks[2].instructions[1], Instruction::MakeClosure { dst, function, captures } if *dst == closure && *function == InstanceId::new(1) && captures.as_slice() == [int(2)])
    );
    assert_eq!(blocks[2].edge_arguments[0], vec![int(2)]);
    let join = &blocks[3];
    assert!(
        matches!(join.instructions[0], Instruction::LoadConst { dst, constant: Constant::I32(0) } if dst == int(5))
    );
    assert!(
        matches!(join.instructions[1], Instruction::Binary { dst, op: BinaryOp::Div, lhs, rhs } if (dst, lhs, rhs) == (int(6), int(5), int(4)))
    );
    assert_eq!(join.instruction_spans[1], Span::new(2, 3));
    assert_eq!(join.instruction_scopes[1], 0);
}

#[test]
fn work_is_linear_along_a_parameter_chain_and_cancellation_is_checked() {
    const BLOCKS: usize = 128;
    let mut blocks = Vec::new();
    for index in 0..BLOCKS {
        let next = index + 1;
        let mut block = match index {
            0 => block(
                vec![load(int(0), Constant::I32(42))],
                Terminator::Jump(BlockId::new(next)),
            ),
            index if next == BLOCKS => block(
                vec![Instruction::Move {
                    dst: int(next),
                    src: int(index),
                }],
                Terminator::Return(Some(int(next))),
            ),
            _ => block(vec![], Terminator::Jump(BlockId::new(next))),
        };
        if index != 0 {
            block.parameters.push(int(index));
        }
        if next != BLOCKS {
            block.edge_arguments[0].push(int(index));
        }
        blocks.push(block);
    }
    let function = function(
        "main",
        0,
        &[Some(BuiltinType::I32); BLOCKS + 1],
        BuiltinType::I32,
        blocks,
    );
    let cancel = CancellationToken::default();
    let mut module = verify_mir(module(vec![function]), &cancel)
        .unwrap()
        .into_unverified();
    let mut statistics = PassStatistics::default();
    let mut work = Work::checked(&cancel, false, 16 * BLOCKS);
    simplify(&mut module.functions, &mut statistics, &mut work).unwrap();
    assert_eq!(statistics.constants_folded, 1);
    assert!(matches!(
        module.functions[0].blocks[BLOCKS - 1].instructions[0],
        Instruction::LoadConst {
            constant: Constant::I32(42),
            ..
        }
    ));

    work.used = 0;
    work.limit = 10 * BLOCKS;
    assert_eq!(
        simplify(&mut module.functions, &mut statistics, &mut work)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Limit {
            resource: "MIR optimization work",
            limit: 10 * BLOCKS
        }
    );
    cancel.cancel();
    assert_eq!(
        simplify(&mut module.functions, &mut statistics, &mut work)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Cancelled
    );
}
