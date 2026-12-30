use super::*;
use crate::compact::graph::OptConfig;
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    jit::{
        Allocation, AllocationLayout, CallSite, CallTarget, ClosureDispatch, ClosureInputs,
        Constructor, ConstructorKind, GroupResult, Home, InstalledOp, JitBlock, JitSlot,
        ScalarOperand,
    },
    layout::transport::ScalarGroup,
    numeric_exec::payload::operation::ScalarOperation,
};
use kagari_types::{
    arithmetic::IntegerBinaryOp,
    scalar::{BuiltinType, IntegerType},
    ty::{Ty, TyKind},
};

fn body(instructions: Vec<JitInstruction>) -> JitBody {
    JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![],
        param_count: 0,
        refs: Box::default(),
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: Default::default(),
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions,
            terminator: ScalarTerminator::Return {
                pc: 4,
                value: JitSlot::Empty,
            },
        }],
    }
}

fn direct(pc: usize, target: usize) -> JitInstruction {
    JitInstruction::Direct(Box::new(DirectCall {
        slot: None,
        scalar_receiver: false,
        captures: None,
        pc,
        target,
        args: Default::default(),
        result: JitSlot::Empty,
    }))
}

fn schedule(input: &[Option<JitBody>]) -> Schedule {
    let cancel = CancellationToken::default();
    let graph = Graph::new(input, OptConfig::default(), &cancel).unwrap();
    Schedule::derive(&graph, &cancel).unwrap()
}

#[test]
fn checked_division_is_a_terminal_failure_not_a_runtime_transition() {
    let mut leaf = body(vec![JitInstruction::Numeric {
        pc: 1,
        fits: false,
        op: ScalarOperation::Integer {
            domain: IntegerType::I32,
            op: IntegerBinaryOp::Div,
        },
        dst: 0,
        lhs: ScalarOperand::Immediate(42),
        rhs: Some(ScalarOperand::Immediate(0)),
    }]);
    leaf.slots.push(ValueType::I32);
    leaf.ssa.homes = Box::new([Home::Scalar(0)]);
    let plan = schedule(&[Some(body(vec![direct(1, 1), direct(2, 1)])), Some(leaf)]);
    assert_eq!(plan.order, [1, 0]);
    for f in &plan.functions {
        assert_eq!(
            f.effects,
            Effects {
                may_fail: true,
                ..Effects::NONE
            }
        );
        assert!(f.frame == FrameExposure::Never);
    }
    assert_eq!(plan.functions[0].calls.len(), 2);
    assert!(
        plan.functions[0]
            .calls
            .iter()
            .all(|edge| matches!(edge.admission, Admission::Reserved))
    );
}

#[test]
fn recursive_stack_checks_do_not_seed_effects_but_a_reservation_miss_does() {
    let mut input = [
        Some(body(vec![direct(0, 1)])),
        Some(body(vec![direct(0, 2)])),
        Some(body(vec![direct(0, 1), direct(1, 3)])),
        Some(body(vec![])),
        Some(body(vec![])),
    ];
    let plan = schedule(&input);
    for f in &plan.functions[..3] {
        assert!(!f.effects.may_collect && !f.effects.may_inspect && !f.effects.may_reenter);
        assert!(f.frame == FrameExposure::DuringCall);
        assert!(matches!(f.calls[0].admission, Admission::Check));
    }
    assert!(
        plan.functions[1]
            .handoff
            .unwrap()
            .inputs()
            .eq([Input::Context])
    );

    let mut leaf = body(vec![JitInstruction::Allocate(Box::new(Allocation {
        site: Constructor {
            pc: 0,
            dst: 0,
            kind: ConstructorKind::ScalarArray,
            requires_host_check: false,
            args: Default::default(),
        },
        layout: AllocationLayout {
            header: 0,
            request: 1,
            bitmap: None,
        },
    }))]);
    leaf.refs = Box::new([SlotType::Value(Ty::array(Box::new(Ty::builtin(
        BuiltinType::I32,
    ))))]);
    leaf.ssa.homes = Box::new([Home::Root(0)]);
    input[3] = Some(leaf);
    let plan = schedule(&input);
    for f in &plan.functions[..4] {
        assert_eq!(
            f.effects,
            Effects {
                may_collect: true,
                may_fail: true,
                ..Effects::NONE
            }
        );
        assert!(f.frame == FrameExposure::DuringCall);
    }
    assert_eq!(plan.functions[4].effects, Effects::NONE);

    input[3] = None;
    let plan = schedule(&input);
    for f in &plan.functions[..4] {
        assert_eq!(f.effects, Effects::UNKNOWN);
    }
    assert_eq!(plan.functions[2].calls.len(), 1);
    assert_eq!(plan.functions[4].effects, Effects::NONE);
}

#[test]
fn large_outgoing_windows_do_not_cut_private_edges_or_seed_unknown_effects() {
    let mut child = body(vec![direct(0, 3)]);
    child.outgoing_scalars = 0x8000;
    let plan = schedule(&[
        Some(body(vec![direct(0, 1)])),
        Some(body(vec![direct(0, 2)])),
        Some(child),
        Some(body(vec![direct(0, 3)])),
    ]);
    for f in &plan.functions {
        assert!(!f.effects.may_collect && !f.effects.may_inspect && !f.effects.may_reenter);
        assert_eq!(f.calls.len(), 1);
        assert!(matches!(f.calls[0].admission, Admission::Check));
    }
}

#[test]
fn private_group_out_precedes_receiver_or_environment_and_offline_keeps_it_last() {
    use Input::*;

    let mut child = body(vec![]);
    child.group_result = Some(GroupResult {
        words: ScalarGroup::Two([ValueType::I32, ValueType::F64]),
        root: false,
    });
    child.slots = vec![ValueType::I32, ValueType::F64];
    child.param_count = 2;
    child.scalar_receiver = true;
    child.refs = Box::new([SlotType::Value(Ty::array(Box::new(Ty::builtin(
        BuiltinType::I32,
    ))))]);
    child.ref_count = 1;
    let expected = [Context, Reply, Receiver, Root(0), Scalar(1)];
    for frame in [FrameExposure::Never, FrameExposure::DuringCall] {
        let handoff = Handoff::new(&child, frame, None).unwrap();
        assert!(handoff.inputs().eq(expected));
    }
    let imported = Handoff::import(true, 1, 1, true);
    assert!(imported.inputs().eq([
        Context,
        Reply,
        CaptureRoots,
        CaptureScalars,
        Root(0),
        Scalar(0),
    ]));
    child.ref_count = 0;
    child.refs = Box::default();
    let function = Function {
        frame: FrameExposure::Never,
        handoff: Some(Handoff::new(&child, FrameExposure::Never, None).unwrap()),
        ..Function::default()
    };
    let offline = function.offline(&child, &[]).core.unwrap();
    assert!(offline.inputs().eq([Context, Scalar(0), Scalar(1), Reply]));
}

#[test]
fn dispatch_and_capture_misses_are_unknown_even_with_a_reserved_hit() {
    let JitInstruction::Direct(mut arm) = direct(1, 1) else {
        unreachable!()
    };
    arm.captures = Some(ClosureInputs {
        receiver: 0,
        refs: 0,
        scalars: 0,
        dispatch_tag: 1,
    });
    let dispatch = ClosureDispatch {
        call: CallSite {
            pc: 1,
            self_tail: false,
            target: CallTarget::Closure(0),
            args: arm.args,
            result: arm.result,
        },
        signature: None,
        arms: Box::new([*arm.clone()]),
    };
    for op in [
        JitInstruction::Direct(arm),
        JitInstruction::Dispatch(Box::new(dispatch)),
    ] {
        let mut caller = body(vec![op]);
        caller.ref_count = 1;
        caller.refs = Box::new([SlotType::Value(Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(Ty::builtin(BuiltinType::Unit)),
        }))]);
        caller.ssa.homes = Box::new([Home::Root(0)]);
        let plan = schedule(&[Some(caller), Some(body(vec![]))]);
        assert_eq!(plan.functions[1].effects, Effects::NONE);
        assert!(matches!(
            plan.functions[0].calls[0].admission,
            Admission::Reserved
        ));
        assert_eq!(plan.functions[0].effects, Effects::UNKNOWN);
    }
}

#[test]
fn opaque_callbacks_and_guarded_native_replay_allow_all_effects() {
    for op in [
        JitInstruction::Call(CallSite {
            pc: 0,
            self_tail: false,
            target: CallTarget::Native(0),
            args: Default::default(),
            result: JitSlot::Empty,
        }),
        JitInstruction::Primitive {
            pc: 0,
            kind: InstalledOp::UnitLeaf(0),
            args: Default::default(),
            result: JitSlot::Empty,
        },
        JitInstruction::Effect {
            pc: 0,
            inputs: [JitSlot::Empty; 3],
            output: JitSlot::Empty,
        },
    ] {
        let plan = schedule(&[Some(body(vec![direct(0, 1)])), Some(body(vec![op]))]);
        for f in plan.functions {
            assert!(f.effects.may_collect && f.effects.may_inspect && f.effects.may_reenter);
            assert!(f.effects.may_mutate && f.effects.may_fail && f.effects.may_cleanup);
        }
    }
}

#[test]
fn inspection_propagates_independently_and_reentry_implies_both() {
    // The projection has no inspection-only opcode. Exercise that contract
    // directly rather than assuming a particular Native import is capture.
    let mut functions = [Effects::NONE; 4].map(|effects| Function {
        effects,
        ..Function::default()
    });
    functions[1].effects.may_inspect = true;
    functions[2].effects.may_collect = true;
    functions[3].effects.may_reenter = true;
    let callers = [vec![], vec![0], vec![0], vec![]];
    let cancel = CancellationToken::default();
    propagate(&mut functions, &callers, &cancel).unwrap();
    assert!(functions[3].effects.may_collect && functions[3].effects.may_inspect);
    assert!(functions[0].effects.may_collect && functions[0].effects.may_inspect);
    assert!(!functions[0].effects.may_reenter);
    assert!(!functions[1].effects.may_collect);
    assert!(!functions[2].effects.may_inspect);
    let callers = [vec![], vec![], vec![], vec![1]];
    propagate(&mut functions, &callers, &cancel).unwrap();
    assert!(functions[1].effects.may_collect && functions[1].effects.may_inspect);
    assert!(functions[1].effects.may_reenter);
}
