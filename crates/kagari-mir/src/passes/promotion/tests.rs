use super::apply;
use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirCarrier, MirFunction, MirLocal, MirModule, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction as I, MirValue, Terminator as T},
    passes::{OptLevel, PassOptions, Work, rotation},
    program::{
        optimize_program,
        records::MirProgram,
        updates::{self, EvidenceInputs, fixtures::evidence},
        verify_program,
    },
    verify::{VerifiedMirModule, verify_mir},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::ValueType,
    effects::EffectSet,
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    operations::BinaryOp,
    slots::SemanticSlots,
    updates::BodyClassification,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::slice;

fn value(index: usize) -> MirValue {
    MirValue {
        temp: TempId::new(index),
        ty: if index == 0 {
            ValueType::Bool
        } else {
            ValueType::I32
        },
    }
}

fn literal(index: usize) -> I {
    I::LoadConst {
        dst: value(index),
        constant: Constant::I32(index as i32),
    }
}

fn store(local: usize, src: usize) -> I {
    I::StoreLocal {
        local: LocalId::new(local),
        src: value(src),
    }
}

fn load(dst: usize, local: usize) -> I {
    I::LoadLocal {
        dst: value(dst),
        local: LocalId::new(local),
    }
}

fn branch(yes: usize, no: usize) -> T {
    T::Branch {
        cond: value(0),
        then_block: BlockId::new(yes),
        else_block: BlockId::new(no),
    }
}

fn jump(id: usize) -> T {
    T::Jump(BlockId::new(id))
}

fn block(instructions: Vec<I>, term: T) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instruction_spans: (0..instructions.len())
            .map(|n| Span::new(n, n + 1))
            .collect(),
        instruction_scopes: vec![0; instructions.len()],
        instructions,
        terminator: Some(term),
        terminator_span: Some(Span::new(20, 21)),
        terminator_scope: Some(0),
    }
}

fn module(blocks: Vec<BasicBlock>, temps: usize, locals: usize) -> MirModule {
    let identity = ModuleIdentity::single_file("promotion");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "f", 0)
        .unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let mut semantic = SemanticSlots {
        registers: (0..temps).map(|n| (n, int.clone())).collect(),
        locals: (0..locals).map(|n| (n, int.clone())).collect(),
        result: Some(int),
        ..Default::default()
    };
    semantic.registers.insert(0, Ty::builtin(BuiltinType::Bool));
    let effects = blocks.iter().fold(EffectSet::default(), |effects, block| {
        block.instructions.iter().fold(
            effects.union(block.terminator.as_ref().unwrap().effects()),
            |effects, op| effects.union(op.effects()),
        )
    });
    let function = MirFunction {
        id: InstanceId::new(0),
        instance: ConcreteFunctionIdentity {
            declaration,
            arguments: vec![],
            generated: None,
        },
        semantic,
        carriers: Default::default(),
        name: "f".into(),
        params: vec![],
        return_type: ValueType::I32,
        locals: (0..locals)
            .map(|n| MirLocal {
                name: format!("x{n}"),
                ty: ValueType::I32,
            })
            .collect(),
        temps: (0..temps).map(|n| MirTemp { ty: value(n).ty }).collect(),
        entry: BlockId::new(0),
        blocks,
        effects,
        debug: MirFunctionDebugMetadata {
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
    };
    MirModule {
        identity,
        source_name: "promotion".into(),
        functions: vec![function],
        abi: Default::default(),
        module_slots: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        external_types: vec![],
        native_targets: vec![],
        interface_instances: vec![],
    }
}

fn run(module: MirModule, limit: usize, rotate: bool) -> VerifiedMirModule {
    let cancel = CancellationToken::default();
    let mut raw = verify_mir(module, &cancel).unwrap().into_unverified();
    let mut work = Work::checked(&cancel, true, limit);
    if rotate {
        rotation::apply(&mut raw.functions[0], &mut work).unwrap();
    }
    apply(&mut raw.functions[0], &mut work).unwrap();
    verify_mir(raw, &cancel).unwrap()
}

#[test]
fn live_join_extends_both_branch_arms_without_overwriting_existing_arguments() {
    let mut left = block(vec![store(0, 1), store(1, 2)], branch(3, 3));
    left.edge_arguments = [vec![value(1)], vec![value(2)]];
    let mut right = block(vec![store(0, 2), store(1, 1)], jump(3));
    right.edge_arguments[0].push(value(1));
    let mut join = block(
        vec![
            load(4, 0),
            store(1, 3),
            load(5, 1),
            I::Binary {
                dst: value(6),
                lhs: value(4),
                rhs: value(5),
                op: BinaryOp::Div,
            },
        ],
        T::Return(Some(value(6))),
    );
    join.parameters.push(value(3));
    join.instruction_scopes[3] = 1;
    let mut raw = module(
        vec![
            block(
                vec![
                    I::LoadConst {
                        dst: value(0),
                        constant: Constant::Bool(true),
                    },
                    literal(1),
                    literal(2),
                ],
                branch(1, 2),
            ),
            left,
            right,
            join,
        ],
        7,
        2,
    );
    let debug = &mut raw.functions[0].debug;
    debug.locals.push(MirLocalDebugInfo {
        local: LocalId::new(0),
        name: "x0".into(),
        span: Span::default(),
        ty: ValueType::I32,
        is_parameter: false,
    });
    debug.lexical_scopes.push(MirLexicalScope {
        parent: Some(0),
        local: Some(LocalId::new(0)),
    });
    let result = run(raw, 10_000, false);
    let blocks = &result.functions[0].blocks;
    let [original, merged] = blocks[3].parameters.as_slice() else {
        panic!("only x0 is live in")
    };
    assert_eq!(*original, value(3));
    assert_eq!(
        blocks[1].edge_arguments,
        [vec![value(1), value(1)], vec![value(2), value(1)]]
    );
    assert_eq!(blocks[2].edge_arguments[0], [value(1), value(2)]);
    assert!(
        matches!(blocks[3].instructions.as_slice(), [I::Binary { op: BinaryOp::Div, lhs, rhs, .. }] if lhs == merged && rhs == original)
    );
    assert_eq!(blocks[3].instruction_spans, [Span::new(3, 4)]);
    assert_eq!(blocks[3].instruction_scopes, [1]);
    assert!(
        !result
            .analysis(InstanceId::new(0))
            .unwrap()
            .block(BlockId::new(3))
            .unwrap()
            .points[0]
            .debug_available()
            .contains_local(LocalId::new(0))
    );
}

#[test]
fn loop_swap_keeps_parallel_inputs_after_trivial_self_parameter_folds() {
    let raw = module(
        vec![
            block(
                vec![
                    I::LoadConst {
                        dst: value(0),
                        constant: Constant::Bool(true),
                    },
                    literal(1),
                    literal(2),
                    store(0, 1),
                    store(1, 1),
                    store(2, 2),
                ],
                jump(1),
            ),
            block(vec![load(3, 0), load(4, 1), load(5, 2)], branch(2, 3)),
            block(vec![store(0, 3), store(1, 5), store(2, 4)], jump(1)),
            block(
                vec![I::Binary {
                    dst: value(6),
                    op: BinaryOp::Sub,
                    lhs: value(4),
                    rhs: value(3),
                }],
                T::Return(Some(value(6))),
            ),
        ],
        7,
        3,
    );
    let result = run(raw.clone(), 10_000, false);
    let f = &result.functions[0];
    let [x, y] = f.blocks[1].parameters.as_slice() else {
        panic!("two live loop values")
    };
    assert_eq!(f.temps.len(), raw.functions[0].temps.len());
    assert_eq!(f.blocks[0].edge_arguments[0], [value(1), value(2)]);
    assert_eq!(f.blocks[2].edge_arguments[0], [*y, *x]);
    assert!(
        matches!(f.blocks[3].instructions[0], I::Binary { lhs, rhs, .. } if lhs == *x && rhs == value(1))
    );
    assert!(
        f.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .all(|i| !matches!(i, I::LoadLocal { .. } | I::StoreLocal { .. }))
    );
    let skipped = run(raw.clone(), 100, false);
    assert_eq!(
        skipped.functions[0].to_string(),
        raw.functions[0].to_string()
    );
}

#[test]
fn early_exit_and_backedge_feed_distinct_joins_without_promoting_a_cell() {
    let cell = |index| MirValue {
        temp: TempId::new(index),
        ty: ValueType::HeapObject,
    };
    let home = LocalId::new(1);
    // Two joins need fresh values, but x0 is loaded only once. The
    // flag load frees a second ID whose original type is different.
    let flag = MirValue {
        temp: TempId::new(6),
        ty: ValueType::Bool,
    };
    let mut raw = module(
        vec![
            block(
                vec![
                    I::LoadConst {
                        dst: value(0),
                        constant: Constant::Bool(true),
                    },
                    store(2, 0),
                    literal(1),
                    store(0, 1),
                    I::MakeCell {
                        dst: cell(4),
                        value: value(1),
                    },
                    I::StoreLocal {
                        local: home,
                        src: cell(4),
                    },
                ],
                jump(1),
            ),
            block(
                vec![I::LoadLocal {
                    dst: flag,
                    local: LocalId::new(2),
                }],
                T::Branch {
                    cond: flag,
                    then_block: BlockId::new(2),
                    else_block: BlockId::new(3),
                },
            ),
            block(vec![literal(2), store(0, 2)], branch(1, 3)),
            block(
                vec![
                    load(3, 0),
                    I::LoadLocal {
                        dst: cell(5),
                        local: home,
                    },
                    I::WriteCell {
                        cell: cell(5),
                        value: value(3),
                    },
                ],
                T::Return(Some(value(3))),
            ),
        ],
        7,
        3,
    );
    let f = &mut raw.functions[0];
    f.locals[2].ty = ValueType::Bool;
    f.semantic.locals.insert(2, Ty::builtin(BuiltinType::Bool));
    f.temps[6].ty = ValueType::Bool;
    f.semantic
        .registers
        .insert(6, Ty::builtin(BuiltinType::Bool));
    f.locals[1].ty = ValueType::HeapObject;
    f.carriers.locals.insert(1, MirCarrier::Cell);
    for index in [4, 5] {
        f.temps[index].ty = ValueType::HeapObject;
        f.carriers.registers.insert(index, MirCarrier::Cell);
    }
    let original_temps = f.temps.len();
    let result = run(raw, 10_000, false);
    assert_eq!(result.functions[0].temps.len(), original_temps);
    let blocks = &result.functions[0].blocks;
    let [header] = blocks[1].parameters.as_slice() else {
        panic!("loop input")
    };
    let [exit] = blocks[3].parameters.as_slice() else {
        panic!("exit input")
    };
    assert_ne!(header, exit);
    assert_eq!(blocks[0].edge_arguments[0], [value(1)]);
    assert_eq!(blocks[1].edge_arguments[1], [*header]);
    assert_eq!(blocks[2].edge_arguments, [vec![value(2)], vec![value(2)]]);
    assert!(
        matches!(blocks[0].instructions.last(), Some(I::StoreLocal { local, .. }) if *local == home)
    );
    assert!(
        matches!(blocks[3].instructions.as_slice(), [I::LoadLocal { local, dst }, I::WriteCell { cell, value }] if *local == home && cell == dst && value == exit)
    );
    assert!(matches!(blocks[3].terminator, Some(T::Return(Some(v))) if v == *exit));
}

#[test]
fn rotated_latch_passes_the_updated_counter_and_other_live_values_in_parallel() {
    let mut raw = module(
        vec![
            block(
                vec![
                    literal(1),
                    literal(2),
                    store(1, 1),
                    store(2, 2),
                    store(3, 1),
                ],
                jump(1),
            ),
            block(
                vec![
                    load(3, 1),
                    load(4, 0),
                    I::Binary {
                        dst: value(0),
                        op: BinaryOp::Lt,
                        lhs: value(3),
                        rhs: value(4),
                    },
                ],
                branch(3, 5),
            ),
            // The latch precedes the head in semantic order. Physical layout
            // can still give this branch a backwards, copy-free taken edge.
            block(
                vec![
                    load(6, 1),
                    literal(7),
                    I::Binary {
                        dst: value(8),
                        op: BinaryOp::Add,
                        lhs: value(6),
                        rhs: value(7),
                    },
                    store(1, 8),
                ],
                jump(1),
            ),
            block(vec![load(5, 2), store(2, 1)], jump(4)),
            block(vec![load(10, 3)], jump(2)),
            block(vec![load(9, 2)], T::Return(Some(value(9)))),
        ],
        11,
        4,
    );
    add_parameter(&mut raw.functions[0]);
    let result = run(raw, 10_000, true);
    let blocks = &result.functions[0].blocks;
    assert!(
        matches!(blocks[2].terminator, Some(T::Branch { then_block, .. }) if then_block == BlockId::new(3))
    );
    let [counter, other] = blocks[3].parameters.as_slice() else {
        panic!("both live homes should be promoted");
    };
    assert_ne!(counter, other);
    assert_eq!(blocks[1].edge_arguments[0], [value(1), value(2)]);
    assert_eq!(blocks[2].edge_arguments[0], [value(8), value(1)]);
    assert!(matches!(blocks[2].instructions.as_slice(), [
        I::LoadConst { .. },
        I::Binary { dst, op: BinaryOp::Add, lhs, rhs },
        I::LoadLocal { local, dst: limit },
        I::Binary { op: BinaryOp::Lt, lhs: tested, rhs: bound, .. },
    ] if lhs == counter && *rhs == value(7) && *dst == value(8) && tested == dst
        && local.index() == 0 && bound == limit));
    assert!(blocks[3].instructions.is_empty());
    let [exit] = blocks[5].parameters.as_slice() else {
        panic!("exit phi")
    };
    assert_eq!(blocks[1].edge_arguments[1], [value(2)]);
    assert_eq!(blocks[2].edge_arguments[1], [value(1)]);
    assert!(matches!(blocks[5].terminator, Some(T::Return(Some(value))) if value == *exit));
    assert!(
        blocks[4].instructions.is_empty(),
        "unrelated direct home is still promoted"
    );
}

fn add_parameter(f: &mut MirFunction) {
    let local = LocalId::new(0);
    f.params.push(MirParameter {
        local,
        name: "limit".into(),
        ty: ValueType::I32,
    });
    f.semantic.params.insert(0, Ty::builtin(BuiltinType::I32));
    f.debug.locals.push(MirLocalDebugInfo {
        local,
        name: "limit".into(),
        span: Span::default(),
        ty: ValueType::I32,
        is_parameter: true,
    });
}

// Give the named fixture a generated child whose capture is the join's old
// snapshot. Neither the child nor the creation is needed for the return value.
fn capture_snapshot(mut raw: MirModule, snapshot: MirValue) -> MirProgram {
    let mut sources = evidence(slice::from_mut(&mut raw)).unwrap().sources;
    let owner = &mut raw.functions[0];
    let mut body = module(
        vec![block(
            vec![load(1, 0), store(1, 1), load(2, 1)],
            T::Return(Some(value(2))),
        )],
        3,
        2,
    )
    .functions
    .remove(0);
    add_parameter(&mut body);
    body.id = InstanceId::new(1);
    body.instance = ConcreteFunctionIdentity {
        declaration: DefinitionId::root(raw.identity.clone()).unwrap(),
        generated: Some(
            GeneratedEntry::Closure {
                owner: owner.instance.clone().into(),
                site: 0,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
        arguments: vec![],
    };
    let dst = MirValue {
        temp: TempId::new(owner.temps.len()),
        ty: ValueType::HeapObject,
    };
    owner.temps.push(MirTemp { ty: dst.ty });
    owner.semantic.registers.insert(
        dst.temp.index(),
        Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(Ty::builtin(BuiltinType::I32)),
        }),
    );
    let create = I::MakeClosure {
        dst,
        function: body.id,
        captures: [snapshot].into_iter().collect(),
    };
    owner.effects = owner.effects.union(create.effects());
    let exit = owner.blocks.last_mut().unwrap();
    exit.instructions.push(create);
    exit.instruction_spans.push(Span::new(12, 14));
    exit.instruction_scopes.push(0);
    sources[0].bodies.push(body.instance.clone());
    let classifications = [
        (
            owner.instance.clone(),
            BodyClassification::Named(owner.instance.declaration.clone()),
        ),
        (
            body.instance.clone(),
            BodyClassification::Closure(owner.instance.clone()),
        ),
    ]
    .into();
    raw.functions.push(body);
    let inputs = EvidenceInputs {
        sources,
        classifications,
        initializers: vec![],
        selections: vec![],
    };
    MirProgram {
        interface_views: Default::default(),
        overflow: Default::default(),
        root: raw.identity.clone(),
        exports: Default::default(),
        update_evidence: updates::build(slice::from_ref(&raw), inputs, &Default::default())
            .unwrap(),
        modules: vec![raw],
    }
}

#[test]
fn release_reseals_the_promoted_join_and_folds_an_existing_snapshot_parameter() {
    let mut left = block(vec![load(3, 1), store(2, 1)], jump(3));
    left.edge_arguments[0].push(value(3));
    let mut right = block(vec![load(4, 1), store(2, 2)], jump(3));
    right.edge_arguments[0].push(value(4));
    let mut exit = block(
        vec![
            load(6, 2),
            I::Binary {
                dst: value(7),
                op: BinaryOp::Sub,
                lhs: value(5),
                rhs: value(6),
            },
        ],
        T::Return(Some(value(7))),
    );
    exit.parameters.push(value(5));
    let mut raw = module(
        vec![
            block(
                vec![
                    load(1, 0),
                    literal(2),
                    store(1, 2),
                    I::Binary {
                        dst: value(0),
                        op: BinaryOp::Lt,
                        lhs: value(1),
                        rhs: value(2),
                    },
                ],
                branch(1, 2),
            ),
            left,
            right,
            exit,
        ],
        8,
        3,
    );
    add_parameter(&mut raw.functions[0]);
    let input = capture_snapshot(raw, value(5));
    let cancel = CancellationToken::default();
    let debug = optimize_program(
        input.clone(),
        &PassOptions {
            level: OptLevel::Debug,
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(
        debug.modules()[0].functions[0]
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter(|op| matches!(op, I::StoreLocal { .. }))
            .count(),
        3
    );
    let result = optimize_program(input.clone(), &PassOptions::default(), &cancel).unwrap();
    let original = &input.update_evidence.bodies[0];
    let refreshed = &result.update_evidence().bodies[0];
    assert_eq!(original.requirement, refreshed.requirement);
    assert_ne!(original.actual_instructions, refreshed.actual_instructions);
    let f = &result.modules()[0].functions[0];
    let exit = f
        .blocks
        .iter()
        .find(|b| matches!(b.terminator, Some(T::Return(_))))
        .unwrap();
    let [merged] = exit.parameters.as_slice() else {
        panic!("only the differing snapshots should need an edge copy: {f}")
    };
    assert!(
        matches!(exit.instructions.as_slice(), [I::Binary { lhs, rhs, op: BinaryOp::Sub, .. }, I::MakeClosure { function, captures, .. }] if *lhs == value(2) && rhs == merged && *function == InstanceId::new(1) && captures.as_slice() == [value(2)])
    );
    assert_eq!(exit.instruction_spans.last(), Some(&Span::new(12, 14)));
    let child = &result.modules()[0].functions[1];
    let child_record = &result.update_evidence().bodies[1];
    assert_eq!(
        child_record.classification,
        BodyClassification::Closure(f.instance.clone())
    );
    assert_eq!(child_record.captures, [Ty::builtin(BuiltinType::I32)]);
    assert!(
        matches!(child.blocks[0].instructions.as_slice(), [I::LoadLocal { local, .. }] if *local == child.params[0].local)
    );
    assert_eq!(f.blocks[0].edge_arguments, [vec![value(1)], vec![value(2)]]);
    assert!(
        f.blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .all(|op| !matches!(op, I::StoreLocal { .. }))
    );
    verify_program(result.into_unverified(), &cancel).unwrap();
}

#[test]
fn optional_planning_leaves_headroom_across_the_whole_module() {
    let mut raw = module(
        vec![block(
            vec![literal(1), store(0, 1), load(2, 0)],
            T::Return(Some(value(2))),
        )],
        3,
        1,
    );
    for index in 1..10 {
        let mut f = raw.functions[0].clone();
        f.id = InstanceId::new(index);
        f.instance.declaration = DefinitionId::root(raw.identity.clone())
            .unwrap()
            .child(DefinitionKind::Function, &format!("f{index}"), 0)
            .unwrap();
        raw.functions.push(f);
    }
    let cancel = CancellationToken::default();
    let mut raw = verify_mir(raw, &cancel).unwrap().into_unverified();
    let mut work = Work::checked(&cancel, true, 400);
    apply(&mut raw.functions[0], &mut work).unwrap();
    assert!(work.used <= work.limit / 2, "{} visits", work.used);
    let result = verify_mir(raw, &cancel).unwrap();
    assert!(
        matches!(result.functions[0].blocks[0].terminator, Some(T::Return(Some(v))) if v == value(1))
    );
    assert!(
        matches!(result.functions[9].blocks[0].terminator, Some(T::Return(Some(v))) if v == value(2))
    );
}
