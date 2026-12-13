use super::{MAX_DUPLICATED, apply};
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, Terminator as T},
    passes::Work,
    verify::verify_mir,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::ValueType, effects::EffectSet, exec_types::ConcreteFunctionIdentity,
    operations::BinaryOp, slots::SemanticSlots,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn v(index: usize) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: if index == 6 {
            ValueType::Bool
        } else {
            ValueType::I32
        },
    }
}

fn block(parameters: &[usize], instructions: Vec<I>, term: T, edges: [&[usize]; 2]) -> BasicBlock {
    let values = |indices: &[usize]| indices.iter().copied().map(v).collect();
    BasicBlock {
        parameters: values(parameters),
        edge_arguments: edges.map(values),
        instruction_scopes: vec![0; instructions.len()],
        instruction_spans: vec![Span::default(); instructions.len()],
        instructions,
        terminator: Some(term),
        terminator_span: Some(Span::default()),
        terminator_scope: Some(0),
    }
}

fn jump(id: usize) -> T {
    T::Jump(BlockId::new(id))
}

fn branch(yes: usize, no: usize) -> T {
    T::Branch {
        cond: v(6),
        then_block: BlockId::new(yes),
        else_block: BlockId::new(no),
    }
}

// H(x, y): q = x / y; if q < limit { body(q, x) } else { exit(y) }
// body(q, saved_x): commit q; jump H(y, x). The exit also reads x directly.
// With H(0, 2) the swapped division must trap only after the first commit.
fn blocks() -> Vec<BasicBlock> {
    let mut header = block(
        &[3, 4],
        vec![
            I::Binary {
                dst: v(5),
                op: BinaryOp::Div,
                lhs: v(3),
                rhs: v(4),
            },
            I::Binary {
                dst: v(6),
                op: BinaryOp::Lt,
                lhs: v(5),
                rhs: v(2),
            },
        ],
        branch(2, 3),
        [&[5, 3], &[4]],
    );
    header.instruction_spans = vec![Span::new(10, 15), Span::new(17, 23)];
    header.instruction_scopes = vec![1, 1];
    header.terminator_span = Some(Span::new(10, 23));
    header.terminator_scope = Some(1);
    vec![
        block(
            &[],
            [0, 2, 3]
                .into_iter()
                .enumerate()
                .map(|(i, n)| I::LoadConst {
                    dst: v(i),
                    constant: Constant::I32(n),
                })
                .collect(),
            jump(1),
            [&[0, 1], &[]],
        ),
        header,
        block(
            &[7, 10],
            vec![I::StoreLocal {
                local: LocalId::new(0),
                src: v(7),
            }],
            jump(1),
            [&[4, 3], &[]],
        ),
        block(
            &[8],
            vec![I::Binary {
                dst: v(9),
                op: BinaryOp::Sub,
                lhs: v(3),
                rhs: v(8),
            }],
            T::Return(Some(v(9))),
            [&[], &[]],
        ),
    ]
}

fn run(blocks: Vec<BasicBlock>) -> MirFunction {
    let identity = ModuleIdentity::single_file("rotation");
    let local = LocalId::new(0);
    let int = Ty::builtin(BuiltinType::I32);
    let definitions = blocks.iter().flat_map(|block| {
        block
            .parameters
            .iter()
            .copied()
            .chain(block.instructions.iter().filter_map(I::output))
    });
    let count = definitions
        .clone()
        .map(|value| value.temp.index())
        .max()
        .unwrap()
        + 1;
    let mut temps = vec![MirTemp { ty: ValueType::I32 }; count];
    for value in definitions {
        temps[value.temp.index()].ty = value.ty;
    }
    let effects = blocks.iter().fold(EffectSet::default(), |effects, block| {
        block.instructions.iter().fold(
            effects.union(block.terminator.as_ref().unwrap().effects()),
            |effects, op| effects.union(op.effects()),
        )
    });
    let f = MirFunction {
        id: InstanceId::new(0),
        instance: ConcreteFunctionIdentity {
            declaration: DefinitionId::root(identity.clone())
                .unwrap()
                .child(DefinitionKind::Function, "rotate", 0)
                .unwrap(),
            arguments: vec![],
            generated: None,
        },
        name: "rotate".into(),
        params: vec![],
        locals: vec![MirLocal {
            name: "last".into(),
            ty: ValueType::I32,
        }],
        return_type: ValueType::I32,
        semantic: SemanticSlots {
            result: Some(int.clone()),
            locals: [(0, int.clone())].into(),
            registers: temps
                .iter()
                .enumerate()
                .map(|(i, temp)| {
                    (
                        i,
                        if temp.ty == ValueType::Bool {
                            Ty::builtin(BuiltinType::Bool)
                        } else {
                            int.clone()
                        },
                    )
                })
                .collect(),
            ..Default::default()
        },
        temps,
        carriers: Default::default(),
        entry: BlockId::new(0),
        blocks,
        effects,
        debug: MirFunctionDebugMetadata {
            locals: vec![MirLocalDebugInfo {
                local,
                name: "last".into(),
                span: Span::default(),
                is_parameter: false,
                ty: ValueType::I32,
            }],
            lexical_scopes: vec![
                MirLexicalScope {
                    parent: None,
                    local: None,
                },
                MirLexicalScope {
                    parent: Some(0),
                    local: Some(local),
                },
            ],
            ..Default::default()
        },
    };
    let raw = MirModule {
        identity,
        functions: vec![f],
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        source_name: String::new(),
        module_slots: vec![],
        abi: Default::default(),
    };
    let cancel = CancellationToken::default();
    let mut raw = verify_mir(raw, &cancel).unwrap().into_unverified();
    let mut work = Work {
        used: 0,
        limit: 20_000,
        release: true,
        cancel: &cancel,
    };
    apply(&mut raw, &mut work).unwrap();
    verify_mir(raw, &cancel)
        .unwrap()
        .into_unverified()
        .functions
        .remove(0)
}

#[test]
fn swaps_header_inputs_after_the_commit_and_preserves_both_successor_snapshots() {
    let f = run(blocks());
    let [entry, header, body, exit] = f.blocks.as_slice() else {
        panic!("no extra control transfers")
    };
    assert_eq!(entry.edge_arguments[0], [v(0), v(1)]);
    assert_eq!(header.parameters, [v(3), v(4)]);
    assert_eq!(header.instructions.len(), 2);
    let [
        I::StoreLocal { src, .. },
        I::Binary {
            dst: quotient,
            op: BinaryOp::Div,
            lhs,
            rhs,
        },
        I::Binary {
            dst: test,
            op: BinaryOp::Lt,
            lhs: compared,
            rhs: limit,
        },
    ] = body.instructions.as_slice()
    else {
        panic!("the committed store must precede exactly one checked guard: {f}")
    };
    assert_eq!(*src, v(7));
    assert_eq!(quotient, compared);
    assert_ne!(*quotient, v(5));
    assert_eq!(*limit, v(2));
    assert!(
        matches!(body.terminator, Some(T::Branch { cond, then_block, else_block }) if cond == *test && then_block == BlockId::new(2) && else_block == BlockId::new(3))
    );
    assert_eq!(&body.instruction_spans[1..], header.instruction_spans);
    assert_eq!(&body.instruction_scopes[1..], header.instruction_scopes);
    assert_eq!(body.terminator_span, header.terminator_span);
    assert_eq!(body.terminator_scope, header.terminator_scope);
    let incoming = |target: &BasicBlock, ordinal: usize, parameter: MirValue| {
        let column = target
            .parameters
            .iter()
            .position(|p| *p == parameter)
            .unwrap();
        (
            header.edge_arguments[ordinal][column],
            body.edge_arguments[ordinal][column],
        )
    };
    assert_eq!(incoming(body, 0, v(7)), (v(5), *quotient));
    assert_eq!(incoming(body, 0, *lhs), (v(4), *rhs));
    assert_eq!(*rhs, v(10), "reuse the existing x snapshot");
    assert_eq!(incoming(body, 0, *rhs), (v(3), *lhs));
    let I::Binary { lhs: x, rhs: y, .. } = exit.instructions[0] else {
        panic!("exit subtraction")
    };
    assert_eq!(incoming(exit, 1, x), (v(3), *lhs));
    assert_eq!(incoming(exit, 1, y), (v(4), *rhs));
}

#[test]
fn a_parameter_only_guard_keeps_distinct_tuples_on_same_target_edges() {
    let next = MirValue {
        temp: TempId::new(9),
        ty: ValueType::Bool,
    };
    let initial = MirValue {
        temp: TempId::new(5),
        ty: ValueType::Bool,
    };
    let mut entry = blocks().remove(0);
    entry.instructions.push(I::LoadConst {
        dst: initial,
        constant: Constant::Bool(true),
    });
    entry.instruction_spans.push(Span::default());
    entry.instruction_scopes.push(0);
    entry.edge_arguments[0].push(initial);
    let header = block(&[3, 4, 6], vec![], branch(2, 2), [&[3, 4], &[4, 3]]);
    let mut latch = block(
        &[7, 8],
        vec![I::Binary {
            dst: next,
            op: BinaryOp::Lt,
            lhs: v(8),
            rhs: v(7),
        }],
        jump(1),
        [&[8, 7], &[]],
    );
    latch.edge_arguments[0].push(next);
    let f = run(vec![entry, header, latch]);
    let latch = &f.blocks[2];
    assert!(
        matches!(latch.terminator, Some(T::Branch { cond, then_block, else_block })
        if cond == next && then_block == BlockId::new(2) && else_block == then_block)
    );
    assert_eq!(latch.edge_arguments, [vec![v(8), v(7)], vec![v(7), v(8)]]);
}

#[test]
fn a_break_bypassing_the_header_cannot_supply_its_direct_exit_use() {
    let mut cfg = blocks();
    let cond = MirValue {
        temp: TempId::new(11),
        ty: ValueType::Bool,
    };
    cfg[2].instructions.push(I::Binary {
        dst: cond,
        op: BinaryOp::Eq,
        lhs: v(7),
        rhs: v(2),
    });
    cfg[2].instruction_scopes.push(0);
    cfg[2].instruction_spans.push(Span::default());
    cfg[2].terminator = Some(T::Branch {
        cond,
        then_block: BlockId::new(4),
        else_block: BlockId::new(3),
    });
    cfg[2].edge_arguments = [vec![], vec![v(7)]];
    cfg.push(block(&[], vec![], jump(1), [&[4, 3], &[]]));
    let f = run(cfg);
    assert!(matches!(f.blocks[4].terminator, Some(T::Jump(target)) if target == BlockId::new(1)));
    assert_eq!(f.blocks[4].edge_arguments[0], [v(4), v(3)]);
    assert_eq!(f.blocks[3].parameters, [v(8)]);
}

#[test]
fn a_header_write_is_not_duplicated() {
    let mut cfg = blocks();
    let header = &mut cfg[1];
    header.instructions.push(I::StoreLocal {
        local: LocalId::new(0),
        src: v(5),
    });
    header.instruction_spans.push(Span::new(24, 30));
    header.instruction_scopes.push(1);
    let f = run(cfg);
    assert!(matches!(f.blocks[2].terminator, Some(T::Jump(_))));
    assert_eq!(f.blocks[2].instructions.len(), 1);
}

#[test]
fn edge_copies_alone_can_exceed_the_growth_cap() {
    let mut cfg = blocks();
    for index in 11..11 + MAX_DUPLICATED {
        cfg[1].edge_arguments[1].push(v(4));
        cfg[3].parameters.push(v(index));
    }
    let f = run(cfg);
    assert!(matches!(f.blocks[2].terminator, Some(T::Jump(_))));
    assert_eq!(f.blocks[2].edge_arguments[0], [v(4), v(3)]);
    assert_eq!(f.temps.len(), 11 + MAX_DUPLICATED);
}
