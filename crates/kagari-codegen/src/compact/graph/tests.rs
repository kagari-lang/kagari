use super::*;
use crate::{
    compact::{guards::ArrayBounds, physical::call::Schedule},
    diagnostic::BackendDiagnosticKind,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    ids::FunctionRef,
    jit::{
        BlockParams, BodyLayouts, CallArgs, CallSite, CallTarget, Constructor, ConstructorKind,
        DirectCall, FieldLayout, FieldShape, GroupResult, Home, InstalledOp, JitSlot, NativeEffect,
        NativeSsa, ScalarCondition, ScalarSnapshot, Transfer,
    },
    layout::{
        StructFieldLayout, StructLayout, logical::Applications, storage::StorageLayouts,
        transport::ScalarGroup,
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};

#[test]
fn checked_edits_rebuild_edges_and_keep_the_original_recoverable() {
    let cancel = CancellationToken::default();
    let mut join = BlockParams::default();
    let mut joins = Vec::new();
    join.push(&mut joins, &[1, 2], 3, [1, 2]);
    let arm = |dst| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![JitInstruction::Constant {
            dst,
            bits: dst.into(),
        }],
        terminator: ScalarTerminator::Jump {
            target: 3,
            kind: JumpKind::Forward,
        },
    };
    let source = [Some(JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::Bool, ValueType::I32],
        param_count: 1,
        refs: Box::new([]),
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([
                Home::Scalar(0),
                Home::Scalar(1),
                Home::Scalar(1),
                Home::Scalar(1),
            ]),
            joins: joins.into(),
            ..Default::default()
        },
        blocks: vec![
            JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator: ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(0),
                    yes: 1,
                    no: 2,
                },
            },
            arm(1),
            arm(2),
            JitBlock {
                parameters: join,
                staged_entry: 0,
                instructions: vec![],
                terminator: ScalarTerminator::Return {
                    pc: 7,
                    value: JitSlot::Scalar(3),
                },
            },
        ],
    })];
    let mut graph = Graph::new(&source, OptConfig::default(), &cancel).unwrap();
    let cost = EditCost::default();
    let error = graph
        .edit(0, cost, &cancel, |body, _| body.blocks[3].staged_entry = 1)
        .unwrap_err();
    assert!(error.diagnostics[0].message.contains("staged entry"));
    assert!(
        !graph
            .edit(
                0,
                EditCost {
                    growth: 257,
                    ..cost
                },
                &cancel,
                |_, _| panic!("over budget")
            )
            .unwrap()
    );
    for (value, pc, reason) in [(1, 7, "dominate"), (3, 6, "origin"), (0, 7, "return type")] {
        let error = graph
            .edit(0, cost, &cancel, |body, _| {
                body.blocks[3].terminator = ScalarTerminator::Return {
                    pc,
                    value: JitSlot::Scalar(value),
                };
            })
            .unwrap_err();
        assert!(error.diagnostics[0].message.contains(reason));
        assert_eq!(graph.bodies(), source);
    }
    for (preds, inputs, reason) in [
        (&[1, 2][..], &[1, 0][..], "join type"),
        (&[1][..], &[1][..], "predecessor"),
    ] {
        let error = graph
            .edit(0, cost, &cancel, |body, _| {
                let mut joins = Vec::new();
                let join = &mut body.blocks[3].parameters;
                *join = BlockParams::default();
                join.push(&mut joins, preds, 3, inputs.iter().copied());
                body.ssa.joins = joins.into();
            })
            .unwrap_err();
        assert!(error.diagnostics[0].message.contains(reason));
        assert_eq!(graph.bodies(), source);
    }
    assert!(
        graph
            .edit(0, cost, &cancel, |body, _| {
                body.blocks[0].terminator = ScalarTerminator::Jump {
                    target: 1,
                    kind: JumpKind::Forward,
                };
                body.blocks[1].terminator = ScalarTerminator::Return {
                    pc: 7,
                    value: JitSlot::Scalar(1),
                };
                body.blocks.truncate(2);
                body.ssa.joins = Box::new([]);
                body.ssa.homes = Box::new([Home::Scalar(0), Home::Scalar(1)]);
            })
            .unwrap()
    );
    assert_eq!(graph.analysis(0).unwrap().dominance.order, [0, 1]);
    assert_eq!(source[0].as_ref().unwrap().blocks.len(), 4);
    // A small sibling still compiles in either projection order. A
    // mandatory offline consumer rejects the incomplete selection.
    let small = graph.bodies()[0].clone();
    let limits = OptConfig {
        analysis_steps: 12,
        ..OptConfig::default()
    };
    for (hot, cold) in [(0, 1), (1, 0)] {
        let mut pair = [None, None];
        pair[hot] = small.clone();
        pair[cold] = source[0].clone();
        let image = Graph::new(&pair, limits, &cancel).unwrap();
        assert_eq!(image.bodies()[hot], small);
        assert!(image.bodies()[cold].is_none());
        assert!(image.require_all().unwrap_err().is_unsupported());
    }
}

#[test]
fn edit_preserves_poll_coverage_and_the_callee_even_in_sparse_images() {
    let cancel = CancellationToken::default();
    let source = [
        Some(JitBody {
            overflow: Default::default(),
            group_result: None,
            export_leaf: None,
            scalar_receiver: false,
            slots: vec![ValueType::Bool],
            param_count: 1,
            refs: Box::new([]),
            ref_count: 0,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            ssa: NativeSsa {
                homes: Box::new([Home::Scalar(0)]),
                ..Default::default()
            },
            blocks: vec![
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![JitInstruction::Direct(Box::new(DirectCall {
                        slot: None,
                        scalar_receiver: false,
                        captures: None,
                        pc: 2,
                        target: 1,
                        args: Default::default(),
                        result: JitSlot::Empty,
                    }))],
                    terminator: ScalarTerminator::Branch {
                        condition: ScalarCondition::Truthy(0),
                        yes: 1,
                        no: 2,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: ScalarTerminator::Jump {
                        target: 0,
                        kind: JumpKind::BackEdge(6),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: ScalarTerminator::Return {
                        pc: 7,
                        value: JitSlot::Empty,
                    },
                },
            ],
        }),
        None,
    ];
    let mut graph = Graph::new(&source, OptConfig::default(), &cancel).unwrap();
    for change in 0..6 {
        let error = graph
            .edit(0, EditCost::default(), &cancel, |body, _| {
                match change {
                    0 => {
                        body.blocks[1].terminator = ScalarTerminator::Jump {
                            target: 0,
                            kind: JumpKind::Forward,
                        }
                    }
                    1 => body.blocks[0].instructions.clear(),
                    2 | 3 => {
                        let JitInstruction::Direct(call) = &mut body.blocks[0].instructions[0]
                        else {
                            unreachable!()
                        };
                        if change == 2 {
                            call.pc = 7;
                        } else {
                            call.target = usize::MAX;
                        }
                    }
                    4 => body.ssa.origin = Some(1),
                    _ => {
                        // The original poll still exists, but one new cycle bypasses it.
                        body.blocks[0].terminator = ScalarTerminator::Branch {
                            condition: ScalarCondition::Truthy(0),
                            yes: 1,
                            no: 0,
                        };
                        body.blocks.pop();
                    }
                }
            })
            .unwrap_err();
        assert_eq!(
            error.diagnostics[0].kind,
            BackendDiagnosticKind::InvalidInput
        );
        assert_eq!(graph.bodies(), source);
    }
}

#[test]
fn edits_cannot_reinterpret_another_live_root_or_grow_unbudgeted_banks() {
    let cancel = CancellationToken::default();
    let incoming = |arg| {
        let mut param = BlockParams::default();
        let mut joins = Vec::new();
        param.push(&mut joins, &[BlockParams::ENTRY], 4, [arg]);
        (param, joins.into_boxed_slice())
    };
    let (parameters, joins) = incoming(0);
    let source = [Some(JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::I32],
        param_count: 0,
        refs: Box::new([
            SlotType::Cell(Ty::builtin(BuiltinType::I32)),
            SlotType::Cell(Ty::builtin(BuiltinType::Bool)),
            SlotType::Cell(Ty::builtin(BuiltinType::I32)),
        ]),
        ref_count: 3,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            joins,
            homes: Box::new([
                Home::Root(0),
                Home::Root(1),
                Home::Root(2),
                Home::Scalar(0),
                Home::Root(0),
            ]),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters,
            staged_entry: 0,
            instructions: vec![JitInstruction::Field {
                pc: 1,
                receiver: 4,
                layout: FieldLayout {
                    refs: 0,
                    scalars: 1,
                    ordinal: 0,
                    shape: FieldShape::Cell,
                },
                transfer: Transfer::ReadScalar(3),
            }],
            terminator: ScalarTerminator::Return {
                pc: 2,
                value: JitSlot::Scalar(3),
            },
        }],
    })];
    let mut graph = Graph::new(&source, OptConfig::default(), &cancel).unwrap();
    let error = graph
        .edit(0, EditCost::default(), &cancel, |body, _| {
            let JitInstruction::Field { receiver, .. } = &mut body.blocks[0].instructions[0] else {
                unreachable!()
            };
            *receiver = 1;
        })
        .unwrap_err();
    assert!(error.diagnostics[0].message.contains("signature"));
    let error = graph
        .edit(0, EditCost::default(), &cancel, |body, _| {
            // The third parameter has the right type, but Runtime publishes it in a different slot.
            (body.blocks[0].parameters, body.ssa.joins) = incoming(2);
        })
        .unwrap_err();
    assert!(error.diagnostics[0].message.contains("root join"));
    assert!(
        !graph
            .edit(0, EditCost::default(), &cancel, |body, _| {
                body.slots.resize(128, ValueType::I32);
            })
            .unwrap()
    );
    assert_eq!(graph.bodies(), source);
}

#[test]
fn motion_uses_the_entered_edge_preserves_join_rows_and_rejects_alias_writes() {
    let cancel = CancellationToken::default();
    let mut params = BlockParams::default();
    let mut joins = Vec::new();
    params.push(&mut joins, &[0, 2], 4, [1, 5]);
    let field = |pc, receiver, transfer| JitInstruction::Field {
        pc,
        receiver,
        transfer,
        layout: FieldLayout {
            refs: 0,
            scalars: 1,
            ordinal: 0,
            shape: FieldShape::Cell,
        },
    };
    let branch = |yes, no| ScalarTerminator::Branch {
        condition: ScalarCondition::Truthy(0),
        yes,
        no,
    };
    let block = |instructions, terminator| JitBlock {
        parameters: BlockParams::default(),
        staged_entry: 0,
        instructions,
        terminator,
    };
    let cell = SlotType::Cell(Ty::builtin(BuiltinType::I32));
    let mut body = JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::Bool, ValueType::I32, ValueType::I32],
        param_count: 2,
        refs: Box::new([cell.clone(), cell]),
        ref_count: 2,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            joins: joins.into_boxed_slice(),
            homes: Box::new([
                Home::Scalar(0),
                Home::Scalar(1),
                Home::Root(0),
                Home::Root(1),
                Home::Scalar(1),
                Home::Scalar(2),
            ]),
            ..Default::default()
        },
        blocks: vec![
            block(vec![], branch(1, 4)),
            block(vec![field(2, 2, Transfer::ReadScalar(5))], branch(2, 3)),
            block(
                vec![],
                ScalarTerminator::Jump {
                    target: 1,
                    kind: JumpKind::BackEdge(6),
                },
            ),
            block(
                vec![],
                ScalarTerminator::Return {
                    pc: 7,
                    value: JitSlot::Scalar(4),
                },
            ),
            block(
                vec![],
                ScalarTerminator::Return {
                    pc: 8,
                    value: JitSlot::Scalar(1),
                },
            ),
        ],
    };
    body.blocks[1].parameters = params;
    let source = [Some(body.clone())];
    let graph =
        Graph::optimized(&source, OptConfig::default(), Binding::Rebindable, &cancel).unwrap();
    let result = graph.bodies()[0].as_ref().unwrap();
    let ScalarTerminator::Branch { yes, no: 4, .. } = result.blocks[0].terminator else {
        panic!("changed zero-trip edge")
    };
    assert_eq!(result.blocks[yes].instructions, body.blocks[1].instructions);
    assert!(result.blocks[1].instructions.is_empty());
    let order = &graph.analysis(0).unwrap().guards;
    for test in [false, true] {
        assert_eq!(
            order.branch(0, test, yes, 4, |_, _| unreachable!()),
            (test, yes, 4)
        );
        let (jump, taken, fallthrough) = order.branch(1, test, 2, 3, |v, _| !v);
        assert_eq!((taken, fallthrough), (3, 2));
        assert_eq!(
            if jump { taken } else { fallthrough },
            if test { 2 } else { 3 }
        );
    }
    let join = params.get(&result.ssa.joins).unwrap();
    assert_eq!(
        join.inputs(yes as u32).unwrap().collect::<Vec<_>>(),
        [(4, 1)]
    );
    assert_eq!(join.inputs(2).unwrap().collect::<Vec<_>>(), [(4, 5)]);
    assert_eq!(
        Poll::edge(&result.blocks[2].terminator),
        Some(Poll::Jump(6))
    );
    assert_eq!(
        graph.analysis(0).unwrap().has_polls,
        Poll::Jump(6).enabled().is_some()
    );
    // The loop crosses an ordinary Runtime call. Its read proof needs
    // the entire recursive component, but no preheader implementation.
    let call = |pc, target| {
        JitInstruction::Call(CallSite {
            pc,
            target: CallTarget::Current(target),
            self_tail: false,
            args: Default::default(),
            result: JitSlot::Empty,
        })
    };
    let helper = |instructions| {
        Some(JitBody {
            blocks: vec![block(
                instructions,
                ScalarTerminator::Return {
                    pc: 2,
                    value: JitSlot::Empty,
                },
            )],
            ssa: NativeSsa::default(),
            slots: vec![],
            refs: Box::default(),
            param_count: 0,
            ref_count: 0,
            ..body.clone()
        })
    };
    let mut source = [
        Some(body.clone()),
        helper(vec![call(1, 2)]),
        helper(vec![call(1, 1)]),
        helper(vec![]),
    ];
    let caller = source[0].as_mut().unwrap();
    caller.blocks[0].instructions.push(call(0, 3));
    caller.blocks[2].instructions.push(call(4, 1));
    // The preheader split needs growth. Its call proofs must not escape
    // the rejected edit, even though the search already found both sources.
    let mut limited = Graph::new(&source, OptConfig::default(), &cancel).unwrap();
    let original = Arc::clone(&limited.analysis(0).unwrap().guards);
    limited.budgets[0].growth = 0;
    limited.memory(Binding::Current, &cancel).unwrap();
    assert_eq!(limited.bodies(), source);
    assert!(Arc::ptr_eq(&original, &limited.analysis(0).unwrap().guards));
    assert!(limited.fallback(0).is_none());
    assert_eq!(limited.budgets[0].growth, 0);

    let mut graph =
        Graph::optimized(&source, OptConfig::default(), Binding::Current, &cancel).unwrap();
    assert!(
        graph.bodies()[0].as_ref().unwrap().blocks[1]
            .instructions
            .is_empty()
    );
    assert_eq!(graph.assumptions(0).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(graph.fallback(0), source[0].as_ref());
    assert!(graph.fallback(1).is_none());
    let published = graph.bodies()[0].clone();
    let guards = Arc::clone(&graph.analysis(0).unwrap().guards);
    let growth = graph.budgets[0].growth;
    let error = graph
        .edit_with_sources(0, EditCost::default(), Box::new([3]), &cancel, |body, _| {
            body.blocks[3].terminator = ScalarTerminator::Return {
                pc: 99,
                value: JitSlot::Scalar(4),
            };
        })
        .unwrap_err();
    assert!(error.diagnostics[0].message.contains("origin"));
    assert_eq!(graph.bodies()[0], published);
    assert!(Arc::ptr_eq(&guards, &graph.analysis(0).unwrap().guards));
    assert_eq!(graph.budgets[0].growth, growth);
    assert!(graph.assumptions(0).eq([1, 2]));
    assert!(
        graph
            .edit(0, EditCost::default(), &cancel, |_, _| {})
            .unwrap()
    );
    assert!(!Arc::ptr_eq(&guards, &graph.analysis(0).unwrap().guards));
    assert!(graph.assumptions(0).eq([1, 2]));
    // A distinct parameter can alias the input. A store on the latch
    // must prevent reusing the entry value in subsequent iterations.
    body.blocks[2]
        .instructions
        .push(field(5, 3, Transfer::WriteScalar(1)));
    let source = [Some(body)];
    let graph = Graph::optimized(&source, OptConfig::default(), Binding::Current, &cancel).unwrap();
    assert_eq!(graph.bodies(), source);
    let effects = Schedule::derive(&graph, &cancel).unwrap().functions[0].effects;
    assert!(!effects.may_collect && !effects.may_reenter);
}

#[test]
fn replacement_charges_all_temporary_definitions_before_publishing() {
    let cancel = CancellationToken::default();
    let ty = Ty::builtin(BuiltinType::String);
    let source = [Some(JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![],
        param_count: 0,
        refs: Box::new([
            SlotType::Value(ty.clone()),
            SlotType::Value(Ty::tuple(vec![ty.clone()])),
            SlotType::Value(ty),
        ]),
        ref_count: 1,
        outgoing_refs: 1,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([Home::Root(0), Home::Root(1), Home::Root(2)]),
            operands: Box::new([0]),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                JitInstruction::Construct(Constructor {
                    dst: 1,
                    pc: 1,
                    kind: ConstructorKind::Tuple,
                    requires_host_check: false,
                    args: CallArgs {
                        deferred: true,
                        ref_base: 3,
                        roots: 1,
                        ..Default::default()
                    },
                }),
                JitInstruction::Field {
                    pc: 2,
                    receiver: 1,
                    layout: FieldLayout {
                        refs: 1,
                        scalars: 0,
                        ordinal: 0,
                        shape: FieldShape::Tuple,
                    },
                    transfer: Transfer::ReadRoot(2),
                },
            ],
            terminator: ScalarTerminator::Return {
                pc: 3,
                value: JitSlot::Root(2),
            },
        }],
    })];
    let optimize = |growth| {
        Graph::optimized(
            &source,
            OptConfig {
                growth,
                inline_depth: 0,
                ..OptConfig::default()
            },
            Binding::Current,
            &cancel,
        )
        .unwrap()
    };
    let allowed = optimize(3);
    let promoted = allowed.bodies()[0].as_ref().unwrap();
    assert!(matches!(promoted.blocks[0].instructions.as_slice(), [
        JitInstruction::CopyRoot { dst: temp, src: 0 },
        JitInstruction::ClearRoot { dst: 1 },
        JitInstruction::CopyRoot { dst: 2, src },
    ] if temp == src));
    assert_eq!(allowed.budgets[0].growth, 0);
    let effects =
        |graph: &Graph<'_>| Schedule::derive(graph, &cancel).unwrap().functions[0].effects;
    assert!(!effects(&allowed).may_collect);
    for limit in [0, 2] {
        let retained = optimize(limit);
        assert_eq!(retained.bodies(), source);
        assert_eq!(retained.budgets[0].growth, limit);
        assert!(retained.fallback(0).is_none());
        assert!(effects(&retained).may_collect);
    }
}

fn product(name: &str, fields: &[(&str, Ty)]) -> StructLayout {
    let declaration = DefinitionId::root(ModuleIdentity::single_file("array.kgr"))
        .unwrap()
        .child(DefinitionKind::Struct, name, 0)
        .unwrap();
    StructLayout {
        fields: fields
            .iter()
            .map(|(name, ty)| StructFieldLayout {
                visibility: Visibility::Public,
                declaration: declaration.child(DefinitionKind::Field, name, 0).unwrap(),
                name: (*name).into(),
                ty: ty.clone(),
                mutable: false,
            })
            .collect(),
        declaration,
        arguments: vec![],
        is_value: true,
    }
}

#[test]
fn recovered_closure_target_keeps_a_managed_result_adapter() {
    let cancel = CancellationToken::default();
    let item = product("Item", &[("x", Ty::builtin(BuiltinType::I32))]).application();
    let group = GroupResult {
        words: ScalarGroup::One([ValueType::I32]),
        root: false,
    };
    let child = JitBody {
        overflow: Default::default(),
        group_result: Some(group),
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::I32],
        param_count: 0,
        refs: Box::new([]),
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([Home::Scalar(0)]),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![JitInstruction::Constant { dst: 0, bits: 42 }],
            terminator: ScalarTerminator::Return {
                pc: 1,
                value: JitSlot::Group(ScalarGroup::One([0]), None),
            },
        }],
    };
    let mut caller = child.clone();
    caller.refs = Box::new([
        SlotType::Value(Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(item.clone()),
        })),
        SlotType::Value(item),
    ]);
    let mut call = CallSite {
        pc: 2,
        target: CallTarget::Closure(0),
        self_tail: false,
        args: CallArgs::default(),
        result: JitSlot::Root(1),
    };
    caller.group_result = None;
    caller.ssa.homes = Box::new([Home::Root(0), Home::Root(1)]);
    caller.blocks[0].instructions = vec![
        JitInstruction::Construct(Constructor {
            dst: 0,
            pc: 1,
            kind: ConstructorKind::Closure(FunctionRef::new(1)),
            requires_host_check: false,
            args: CallArgs::default(),
        }),
        JitInstruction::Call(call),
    ];
    caller.blocks[0].terminator = ScalarTerminator::Return {
        pc: 3,
        value: call.result,
    };
    let source = [Some(caller.clone()), Some(child.clone())];
    let graph = Graph::optimized(&source, OptConfig::default(), Binding::Current, &cancel).unwrap();
    assert_eq!(graph.bodies()[0], source[0]);

    call.result = JitSlot::Group(ScalarGroup::One([1]), None);
    caller.group_result = Some(group);
    caller.ssa.homes[1] = Home::Scalar(0);
    caller.blocks[0].instructions[1] = JitInstruction::Call(call);
    caller.blocks[0].terminator = ScalarTerminator::Return {
        pc: 3,
        value: call.result,
    };
    let source = [Some(caller), Some(child)];
    let mut graph =
        Graph::optimized(&source, OptConfig::default(), Binding::Current, &cancel).unwrap();
    assert!(graph.assumptions(0).eq([1]));
    let expanded = graph.bodies()[0].clone();
    let guards = Arc::clone(&graph.analysis(0).unwrap().guards);
    let error = graph
        .edit(0, EditCost::default(), &cancel, |body, _| {
            body.ssa.working.scopes.clear();
        })
        .unwrap_err();
    assert!(error.diagnostics[0].message.contains("scope tree"));
    assert_eq!(graph.bodies()[0], expanded);
    assert!(Arc::ptr_eq(&guards, &graph.analysis(0).unwrap().guards));
    assert!(graph.assumptions(0).eq([1]));
    assert_eq!(graph.fallback(0), source[0].as_ref());
}

#[test]
fn installed_buffer_preserves_nominal_storage_and_equal_carrier_lane_order() {
    let cancel = CancellationToken::default();
    let byte = Ty::builtin(BuiltinType::U8);
    let short = Ty::builtin(BuiltinType::U16);
    let pair = product("Pair", &[("x", short.clone()), ("y", byte.clone())]);
    let nested = product(
        "Nested",
        &[("pair", pair.application()), ("z", byte.clone())],
    );
    let flat = product(
        "Flat",
        &[
            ("x", short.clone()),
            ("y", byte.clone()),
            ("z", byte.clone()),
        ],
    );
    let wrapper = product("Wrapper", &[("inner", flat.application())]);
    let other = product("Other", &[("x", byte.clone()), ("y", short), ("z", byte)]);
    let element = wrapper.application();
    let records = [&pair, &nested, &flat, &wrapper, &other];
    let mut values = Applications::derive(
        records.into_iter().map(StructLayout::application),
        |ty| {
            records
                .into_iter()
                .find(|record| &record.application() == ty)
        },
        |_| None,
        [].into_iter(),
        &cancel,
    )
    .unwrap();
    values.bind_products(|_, _| true, &cancel).unwrap();
    assert_eq!(
        values.transport(&nested.application(), true, 3).unwrap(),
        values.transport(&element, true, 3).unwrap()
    );
    let storage = StorageLayouts::default()
        .with_products(&values, &cancel)
        .unwrap();
    let buffer = |item| {
        Ty::native_object(NominalTy {
            declaration: DefinitionId::root(
                ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap(),
            )
            .and_then(|root| root.child(DefinitionKind::NativeType, "Buffer", 0))
            .unwrap(),
            arguments: vec![item],
            associated_types: Default::default(),
        })
    };
    let body = JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![
            ValueType::U64,
            ValueType::I64,
            ValueType::I64,
            ValueType::I64,
        ],
        param_count: 4,
        refs: Box::new([SlotType::Value(buffer(element.clone()))]),
        ref_count: 1,
        outgoing_refs: 1,
        outgoing_scalars: 4,
        ssa: NativeSsa {
            homes: Box::new([
                Home::Scalar(0),
                Home::Scalar(1),
                Home::Scalar(2),
                Home::Scalar(3),
                Home::Root(0),
            ]),
            operands: Box::new([0, 1, 2, 3, 4]),
            applications: Some(Arc::new(BodyLayouts {
                values: Arc::new(values),
                groups: Box::new([]),
            })),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![JitInstruction::Primitive {
                pc: 3,
                kind: InstalledOp::WriteProduct {
                    element: element.clone(),
                    layout: storage.shared_product(&element).unwrap().clone(),
                },
                args: CallArgs {
                    deferred: true,
                    roots: 1,
                    ref_base: 1,
                    scalars: ScalarSnapshot {
                        first: 0,
                        base: 4,
                        count: 4,
                    },
                },
                result: JitSlot::Empty,
            }],
            terminator: ScalarTerminator::Return {
                pc: 4,
                value: JitSlot::Empty,
            },
        }],
    };
    assert_eq!(body.blocks[0].instructions[0].effect(), NativeEffect::Store);
    let source = [Some(body.clone())];
    let mut graph = Graph::new(&source, OptConfig::default(), &cancel).unwrap();
    let err = graph
        .edit(0, EditCost::default(), &cancel, |body, _| {
            body.ssa.operands.swap(1, 2)
        })
        .unwrap_err();
    assert!(err.diagnostics[0].message.contains("signature or origin"));
    let reject = |owner: Ty, element, recipe: &Ty, reason: &str| {
        let mut invalid = body.clone();
        invalid.refs[0] = SlotType::Value(buffer(owner));
        let JitInstruction::Primitive { kind, .. } = &mut invalid.blocks[0].instructions[0] else {
            unreachable!()
        };
        *kind = InstalledOp::WriteProduct {
            element,
            layout: storage.shared_product(recipe).unwrap().clone(),
        };
        let input = [Some(invalid)];
        let err = Graph::new(&input, OptConfig::default(), &cancel)
            .err()
            .unwrap();
        assert!(err.diagnostics[0].message.contains(reason));
    };
    reject(
        element.clone(),
        flat.application(),
        &flat.application(),
        "Buffer application",
    );
    reject(
        element.clone(),
        element,
        &other.application(),
        "Buffer components",
    );
    // The nested pair pads to four bytes, so z is at offset 4, not 3.
    reject(
        nested.application(),
        nested.application(),
        &flat.application(),
        "Buffer components",
    );

    let mut staged = body;
    let ops = &mut staged.blocks[0].instructions;
    let JitInstruction::Primitive { args, .. } = &mut ops[0] else {
        unreachable!()
    };
    args.deferred = false;
    let args = *args;
    ops.insert(0, JitInstruction::StageRoot { src: 4, dst: 1 });
    let input = [Some(staged.clone())];
    let err = Graph::new(&input, OptConfig::default(), &cancel)
        .err()
        .unwrap();
    assert!(err.diagnostics[0].message.contains("Buffer window"));
    staged.blocks[0].instructions[1] = JitInstruction::Call(CallSite {
        pc: 3,
        target: CallTarget::Native(0),
        self_tail: false,
        args,
        result: JitSlot::Empty,
    });
    let input = [Some(staged)];
    assert_eq!(
        Graph::new(&input, OptConfig::default(), &cancel)
            .unwrap()
            .bodies(),
        input
    );
}

#[test]
fn private_array_copy_keeps_both_fault_sites_and_the_escaping_read() {
    let cancel = CancellationToken::default();
    let record = product(
        "Quad",
        &["x", "y", "z", "w"].map(|name| (name, Ty::builtin(BuiltinType::F64))),
    );
    let ty = record.application();
    let values = Applications::derive(
        [ty.clone()].into_iter(),
        |_| Some(&record),
        |_| None,
        [].into_iter(),
        &cancel,
    )
    .unwrap();
    let storage = StorageLayouts::default()
        .with_products(&values, &cancel)
        .unwrap();
    let access = |pc, index, transfer| JitInstruction::ProductArray {
        receiver: 2,
        pc,
        index,
        transfer,
        layout: storage.shared_product(&ty).unwrap().clone(),
    };
    // a[j] = a[i], then return a[j]. A failed read or write must report its
    // own index, and the caller still receives a complete managed value.
    let source = [Some(JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::U64; 2],
        param_count: 2,
        refs: Box::new([
            SlotType::Value(Ty::array(Box::new(ty.clone()))),
            SlotType::Value(ty.clone()),
        ]),
        ref_count: 1,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([
                Home::Scalar(0),
                Home::Scalar(1),
                Home::Root(0),
                Home::Root(1),
                Home::Root(1),
            ]),
            applications: Some(Arc::new(BodyLayouts {
                values: Arc::new(values),
                groups: Box::new([]),
            })),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                access(1, 0, ProductTransfer::ReadRoot(3)),
                access(2, 1, ProductTransfer::WriteRoot(3)),
                access(3, 1, ProductTransfer::ReadRoot(4)),
            ],
            terminator: ScalarTerminator::Return {
                pc: 4,
                value: JitSlot::Root(4),
            },
        }],
    })];
    let mut graph =
        Graph::optimized(&source, OptConfig::default(), Binding::Rebindable, &cancel).unwrap();
    let body = graph.bodies()[0].as_ref().unwrap();
    let guards = &graph.analysis(0).unwrap().guards;
    assert_eq!(guards.bounds(1), ArrayBounds::Dynamic);
    assert_eq!(guards.bounds(2), ArrayBounds::Dynamic);
    assert!(matches!(body.blocks[0].instructions.as_slice(),[
        JitInstruction::ProductArray {pc:1,index:0, transfer:ProductTransfer::Read(a),..},
        JitInstruction::ClearRoot{dst:3},
        JitInstruction::ProductArray {pc:2,index:1, transfer:ProductTransfer::Write(b),..},
        JitInstruction::ProductArray {pc:3,index:1, transfer:ProductTransfer::ReadRoot(4),..},
    ] if a == b && a.len() == 4));
    let err = graph
        .edit(0, EditCost::default(), &cancel, |body, _| {
            let JitInstruction::ProductArray { index, .. } = &mut body.blocks[0].instructions[0]
            else {
                unreachable!()
            };
            *index = 1;
        })
        .unwrap_err();
    assert!(err.diagnostics[0].message.contains("signature or origin"));
}
