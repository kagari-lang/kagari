use super::apply;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, Terminator as T},
    passes::Work,
    verify::{MirVerificationErrorKind, VerifiedMirModule, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    exec_types::ConcreteFunctionIdentity,
    operations::{BinaryOp, UnaryOp},
    slots::SemanticSlots,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn value(index: usize, ty: ValueType) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty,
    }
}

fn int(index: usize) -> MirValue {
    value(index, ValueType::I32)
}

fn load(index: usize, n: i32) -> I {
    I::LoadConst {
        dst: int(index),
        constant: Constant::I32(n),
    }
}

fn flag() -> I {
    I::LoadConst {
        dst: value(0, ValueType::Bool),
        constant: Constant::Bool(false),
    }
}

fn jump(target: usize) -> T {
    T::Jump(BlockId::new(target))
}

fn branch(then_block: usize, else_block: usize) -> T {
    T::Branch {
        cond: value(0, ValueType::Bool),
        then_block: BlockId::new(then_block),
        else_block: BlockId::new(else_block),
    }
}

fn block(instructions: Vec<I>, terminator: T) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: vec![Span::default(); instructions.len()],
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(terminator),
        terminator_span: None,
        terminator_scope: Some(0),
    }
}

fn module(blocks: Vec<BasicBlock>, types: &[BuiltinType]) -> MirModule {
    let identity = ModuleIdentity::single_file("licm");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "main", 0)
        .unwrap();
    let effects = blocks.iter().fold(Default::default(), |effects, block| {
        block.instructions.iter().fold(
            block.terminator.as_ref().unwrap().effects().union(effects),
            |effects, instruction| effects.union(instruction.effects()),
        )
    });
    MirModule {
        functions: vec![MirFunction {
            carriers: Default::default(),
            semantic: SemanticSlots {
                registers: types.iter().copied().map(Ty::builtin).enumerate().collect(),
                result: Some(Ty::builtin(BuiltinType::Unit)),
                ..Default::default()
            },
            id: InstanceId::new(0),
            instance: ConcreteFunctionIdentity {
                declaration,
                generated: None,
                arguments: vec![],
            },
            name: "main".into(),
            params: vec![],
            locals: vec![],
            temps: types
                .iter()
                .map(|&ty| MirTemp {
                    ty: builtin_representation(ty),
                })
                .collect(),
            blocks,
            entry: BlockId::new(0),
            return_type: ValueType::Unit,
            effects,
            debug: MirFunctionDebugMetadata {
                lexical_scopes: vec![MirLexicalScope {
                    parent: None,
                    local: None,
                }],
                ..Default::default()
            },
        }],
        identity,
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

fn run(module: MirModule) -> VerifiedMirModule {
    let cancel = CancellationToken::default();
    let mut module = verify_mir(module, &cancel).unwrap().into_unverified();
    let mut work = Work::checked(&cancel, true, 1_000);
    apply(&mut module.functions, &Default::default(), &mut work).unwrap();
    verify_mir(module, &cancel).unwrap()
}

#[test]
fn release_moves_literals_without_claiming_their_source_path_or_moving_traps() {
    use BuiltinType::{Bool, I32, String};

    let store_span = Span::new(5, 9);
    let statement_span = Span::new(10, 13);
    let local = LocalId::new(0);
    let mut entry = block(vec![flag(), load(1, 7)], jump(1));
    entry.edge_arguments[0] = vec![int(1)];
    let mut header = block(vec![], branch(2, 5));
    header.parameters = vec![int(2)];
    let mut left = block(
        vec![
            load(3, 42),
            I::StoreLocal { local, src: int(2) },
            load(4, 99),
            load(5, 0),
            I::Binary {
                dst: int(6),
                op: BinaryOp::Div,
                lhs: int(3),
                rhs: int(5),
            },
            I::LoadConst {
                dst: value(7, ValueType::Str),
                constant: Constant::Str("literal".into()),
            },
        ],
        jump(1),
    );
    left.edge_arguments[0] = vec![int(3)];
    left.instruction_spans[1] = store_span;
    left.instruction_spans[2] = statement_span;
    left.instruction_scopes[3] = 1;
    left.instruction_spans[4] = Span::new(14, 19);
    left.instruction_scopes[4] = 1;
    let mut right = block(vec![load(8, -1)], jump(1));
    right.edge_arguments[0] = vec![int(8)];
    let mut raw = module(
        vec![
            entry,
            header,
            block(vec![], branch(3, 4)),
            left,
            right,
            block(vec![], T::Return(None)),
        ],
        &[Bool, I32, I32, I32, I32, I32, I32, String, I32],
    );
    let function = &mut raw.functions[0];
    function.locals.push(MirLocal {
        name: "item".into(),
        ty: ValueType::I32,
    });
    function
        .semantic
        .locals
        .insert(local.index(), Ty::builtin(I32));
    function.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "item".into(),
        span: store_span,
        ty: ValueType::I32,
        is_parameter: false,
    });
    function.debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(local),
    });

    let optimized = run(raw);
    let blocks = &optimized.functions[0].blocks;
    assert!(matches!(blocks[0].instructions[2..], [
        I::LoadConst { dst: a, constant: Constant::I32(42) },
        I::LoadConst { dst: b, constant: Constant::I32(99) },
        I::LoadConst { dst: c, constant: Constant::I32(0) },
        I::LoadConst { dst: d, constant: Constant::I32(-1) },
    ] if a == int(3) && b == int(4) && c == int(5) && d == int(8)));
    assert_eq!(blocks[0].instruction_spans, [Span::default(); 6]);
    assert_eq!(blocks[0].instruction_scopes, [0; 6]);
    assert_eq!(blocks[1].parameters, [int(2)]);
    assert_eq!(blocks[0].edge_arguments[0], [int(1)]);
    assert_eq!(blocks[3].edge_arguments[0], [int(3)]);
    assert_eq!(blocks[4].edge_arguments[0], [int(8)]);
    assert!(blocks[4].instructions.is_empty());
    assert!(matches!(blocks[3].instructions.as_slice(), [
        I::StoreLocal { local: stored, src },

        I::Binary { op: BinaryOp::Div, lhs, rhs, .. },
        I::LoadConst { constant: Constant::Str(_), .. },
    ] if *stored == local && *src == int(2) && *lhs == int(3) && *rhs == int(5)));
    assert_eq!(
        blocks[3].instruction_spans,
        [store_span, Span::new(14, 19), Span::default()]
    );
    assert_eq!(blocks[3].instruction_scopes, [0, 1, 0]);

    let analysis = optimized.analysis(InstanceId::new(0)).unwrap();
    let preheader = analysis.block(BlockId::new(0)).unwrap();
    let latch = analysis.block(BlockId::new(3)).unwrap();
    assert!(
        !preheader
            .instruction(2)
            .unwrap()
            .debug_available()
            .contains_local(local)
    );
    assert!(
        latch
            .instruction(1)
            .unwrap()
            .debug_available()
            .contains_local(local)
    );
}

#[test]
fn rotated_single_block_hoists_before_the_guard_without_claiming_the_body_span() {
    let guard = I::Binary {
        dst: value(4, ValueType::Bool),
        op: BinaryOp::Lt,
        lhs: int(1),
        rhs: int(2),
    };
    let invert = I::Unary {
        dst: value(0, ValueType::Bool),
        op: UnaryOp::Not,
        operand: value(4, ValueType::Bool),
    };
    let mut entry = block(vec![load(1, 9), load(2, 3), guard, invert], branch(1, 2));
    let guard_span = Span::new(4, 9);
    let invert_span = Span::new(3, 10);
    entry.instruction_spans[2] = guard_span;
    entry.instruction_spans[3] = invert_span;
    let mut body = block(vec![load(3, 42)], branch(1, 2));
    body.instruction_spans[0] = Span::new(12, 14);
    let optimized = run(module(
        vec![entry, body, block(vec![], T::Return(None))],
        &[
            BuiltinType::Bool,
            BuiltinType::I32,
            BuiltinType::I32,
            BuiltinType::I32,
            BuiltinType::Bool,
        ],
    ));
    let blocks = &optimized.functions[0].blocks;
    assert!(blocks[1].instructions.is_empty());
    assert!(matches!(
        &blocks[0].instructions[2..],
        [
            I::LoadConst {
                constant: Constant::I32(42),
                ..
            },
            I::Binary {
                op: BinaryOp::Lt,
                ..
            },
            I::Unary {
                op: UnaryOp::Not,
                ..
            }
        ]
    ));
    assert_eq!(
        &blocks[0].instruction_spans[2..],
        &[Span::default(), guard_span, invert_span]
    );
}

#[test]
fn declines_cycles_with_multiple_entries_or_a_guarded_multi_block_body() {
    for (case, terminators, literal) in [
        (
            "conditional entry to a multi-block loop",
            vec![branch(1, 3), jump(2), jump(1), T::Return(None)],
            1,
        ),
        (
            "two entries to header",
            vec![branch(1, 2), jump(3), jump(3), jump(3)],
            3,
        ),
        (
            "entry to latch bypasses header",
            vec![branch(1, 3), jump(2), jump(3), jump(2)],
            3,
        ),
    ] {
        let mut blocks: Vec<_> = terminators
            .into_iter()
            .map(|term| block(vec![], term))
            .collect();
        blocks[0].instructions.push(flag());
        blocks[0].instruction_spans.push(Span::default());
        blocks[0].instruction_scopes.push(0);
        blocks[literal].instructions.push(load(1, 42));
        blocks[literal].instruction_spans.push(Span::default());
        blocks[literal].instruction_scopes.push(0);
        let optimized = run(module(blocks, &[BuiltinType::Bool, BuiltinType::I32]));
        assert!(
            matches!(
                &optimized.functions[0].blocks[literal].instructions[..],
                [I::LoadConst {
                    constant: Constant::I32(42),
                    ..
                }]
            ),
            "{case}"
        );
    }
}

#[test]
fn keeps_an_authored_empty_entry_observation() {
    let mut entry = block(vec![], jump(1));
    let span = Span::new(1, 3);
    entry.terminator_span = Some(span);
    let raw = module(
        vec![entry, block(vec![load(0, 42)], jump(1))],
        &[BuiltinType::I32],
    );
    let optimized = run(raw);
    let blocks = &optimized.functions[0].blocks;
    assert!(blocks[0].instructions.is_empty());
    assert_eq!(blocks[0].terminator_span, Some(span));
    assert!(matches!(
        blocks[1].instructions.as_slice(),
        [I::LoadConst {
            constant: Constant::I32(42),
            ..
        }]
    ));
}

#[test]
fn charges_search_work_and_checks_cancellation() {
    let cancel = CancellationToken::default();
    let mut raw = module(vec![block(vec![], T::Return(None))], &[]);
    let mut work = Work::checked(&cancel, true, 1);
    assert!(matches!(
        apply(&mut raw.functions, &Default::default(), &mut work)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Limit {
            resource: "MIR optimization work",
            limit: 1
        }
    ));
    cancel.cancel();
    assert!(matches!(
        apply(&mut raw.functions, &Default::default(), &mut work)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Cancelled
    ));
}
