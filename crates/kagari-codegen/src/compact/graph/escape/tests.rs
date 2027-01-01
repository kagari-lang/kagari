use super::retained_closures;
use crate::compact::graph::{Binding, Graph, OptConfig};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    ids::FunctionRef,
    jit::{
        Allocation, AllocationLayout, CallArgs, CallSite, CallTarget, Constructor, ConstructorKind,
        DirectCall, Home, JitBlock, JitBody, JitInstruction as Op, JitSlot, NativeSsa,
        ScalarCondition, ScalarSnapshot, ScalarTerminator as Term,
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn checked_capture_needs_an_admitted_bypass_not_just_a_deferred_call() {
    // The new closure captures an opaque callback. The traversal either
    // always invokes it, or has a short path that never reads the capture.
    let callback = SlotType::Value(Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(Ty::builtin(BuiltinType::Unit)),
    }));
    let args = CallArgs {
        deferred: true,
        ref_base: 2,
        roots: 1,
        ..Default::default()
    };
    let make = Op::Allocate(Box::new(Allocation {
        site: Constructor {
            pc: 1,
            dst: 2,
            kind: ConstructorKind::Closure(FunctionRef::new(2)),
            requires_host_check: true,
            args,
        },
        layout: AllocationLayout {
            header: 0,
            request: 0,
            bitmap: None,
        },
    }));
    let call = Op::Direct(Box::new(DirectCall {
        slot: Some(FunctionRef::new(1)),
        scalar_receiver: false,
        captures: None,
        pc: 2,
        target: 1,
        result: JitSlot::Empty,
        args: CallArgs {
            scalars: ScalarSnapshot {
                first: 1,
                base: 1,
                count: 1,
            },
            ..args
        },
    }));
    let block = |instructions, terminator| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions,
        terminator,
    };
    let done = |pc| Term::Return {
        pc,
        value: JitSlot::Empty,
    };
    let caller = JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::Bool],
        param_count: 1,
        refs: Box::new([callback.clone(), callback.clone()]),
        ref_count: 1,
        outgoing_refs: 1,
        outgoing_scalars: 1,
        ssa: NativeSsa {
            homes: Box::new([Home::Scalar(0), Home::Root(0), Home::Root(1)]),
            operands: Box::new([1, 0, 2]),
            ..Default::default()
        },
        blocks: vec![block(vec![make.clone(), call.clone()], done(3))],
    };
    let invoke = |receiver, pc| {
        Op::Call(CallSite {
            pc,
            target: CallTarget::Closure(receiver),
            self_tail: false,
            args: CallArgs::default(),
            result: JitSlot::Empty,
        })
    };
    let mut visit = JitBody {
        refs: Box::new([callback]),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([Home::Scalar(0), Home::Root(0)]),
            ..Default::default()
        },
        blocks: vec![block(vec![invoke(1, 1)], done(2))],
        ..caller.clone()
    };
    let action = JitBody {
        slots: vec![],
        param_count: 0,
        ssa: NativeSsa {
            homes: Box::new([Home::Root(0)]),
            ..Default::default()
        },
        blocks: vec![block((1..=7).map(|pc| invoke(0, pc)).collect(), done(8))],
        ..visit.clone()
    };
    let cancel = CancellationToken::default();
    // The traversal fits, but the nested callback needs nine more units.
    // A smaller empty-path decision can still fit with its admission test.
    let config = OptConfig {
        growth: 12,
        ..Default::default()
    };
    let input = [
        Some(caller.clone()),
        Some(visit.clone()),
        Some(action.clone()),
    ];
    let graph = Graph::optimized(&input, config, Binding::Current, &cancel).unwrap();
    assert_eq!(graph.bodies()[0], input[0]);
    let retained = |body: &JitBody| {
        let mut sites = Vec::new();
        retained_closures(body, |pc, target, reason| sites.push((pc, target, reason)));
        sites
    };
    assert_eq!(
        retained(graph.bodies()[0].as_ref().unwrap()),
        [(1, 2, "host-check-without-admission")]
    );

    visit.blocks.insert(
        0,
        block(
            vec![],
            Term::Branch {
                condition: ScalarCondition::Truthy(0),
                yes: 1,
                no: 2,
            },
        ),
    );
    visit.blocks.push(block(vec![], done(3)));
    let input = [Some(caller), Some(visit), Some(action)];
    let graph = Graph::optimized(&input, config, Binding::Current, &cancel).unwrap();
    let body = graph.bodies()[0].as_ref().unwrap();
    let [fragment] = body.ssa.working.fragments.as_slice() else {
        panic!("expected the empty traversal bypass")
    };
    assert!(retained(body).is_empty());
    assert!(matches!(
        body.blocks[0].instructions.as_slice(),
        [Op::ClearRoot { dst }, Op::FrameFits { pc: 2, check_captures: true, .. }]
            if body.ssa.homes[*dst as usize] == Home::Root(1)
    ));
    assert_eq!(body.blocks[fragment.residual].instructions, [make, call]);
    assert_eq!(
        body.blocks[fragment.success].instructions,
        [Op::Poll { pc: 2 }]
    );
}
