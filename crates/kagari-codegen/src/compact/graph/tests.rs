use super::*;
use crate::{compact::guards::ArrayBounds, diagnostic::BackendDiagnosticKind};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    jit::{
        BlockParams, BodyLayouts, CallArgs, CallSite, CallTarget, Constructor, ConstructorKind,
        DirectCall, FieldLayout, FieldShape, Home, JitSlot, NativeSsa, ScalarCondition, Transfer,
    },
    layout::{StructFieldLayout, StructLayout, logical::Applications, storage::StorageLayouts},
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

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
    let graph = Graph::optimized(&source, OptConfig::default(), Binding::Current, &cancel).unwrap();
    assert!(
        graph.bodies()[0].as_ref().unwrap().blocks[1]
            .instructions
            .is_empty()
    );
    assert_eq!(graph.assumptions(0).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(graph.fallback(0), source[0].as_ref());
    assert!(graph.fallback(1).is_none());
    // A distinct parameter can alias the input. A store on the latch
    // must prevent reusing the entry value in subsequent iterations.
    body.blocks[2]
        .instructions
        .push(field(5, 3, Transfer::WriteScalar(1)));
    let source = [Some(body)];
    assert_eq!(
        Graph::optimized(&source, OptConfig::default(), Binding::Current, &cancel)
            .unwrap()
            .bodies(),
        source
    );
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
    for limit in [0, 2] {
        assert_eq!(optimize(limit).bodies(), source);
    }
}

#[test]
fn private_array_copy_keeps_both_fault_sites_and_the_escaping_read() {
    let cancel = CancellationToken::default();
    let declaration = DefinitionId::root(ModuleIdentity::single_file("array.kgr"))
        .unwrap()
        .child(DefinitionKind::Struct, "Quad", 0)
        .unwrap();
    let record = StructLayout {
        fields: ["x", "y", "z", "w"]
            .map(|name| StructFieldLayout {
                visibility: Visibility::Public,
                declaration: declaration.child(DefinitionKind::Field, name, 0).unwrap(),
                name: name.into(),
                ty: Ty::builtin(BuiltinType::F64),
                mutable: false,
            })
            .into(),
        declaration,
        arguments: vec![],
        is_value: true,
    };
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
