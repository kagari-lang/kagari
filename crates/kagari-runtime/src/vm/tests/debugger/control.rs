use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;

use super::{PAGE, variables};
use crate::{
    code::Published,
    debugger::{
        Breakpoint, BreakpointRule, DebugCommand, DebugEndpoint, DebugError, DebugEvent, EditValue,
        HitCondition, InspectQuery, InspectReply, StackFrame, StopId, StopReason,
    },
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm,
        tests::{compile_as, function},
    },
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/execution/self-tail.kgr");

fn stopped(endpoint: &DebugEndpoint, expected: StopReason) -> (StopId, Vec<StackFrame>) {
    let DebugEvent::Stopped {
        id,
        site,
        reason,
        frame_count,
        diagnostic,
        thread,
    } = endpoint.recv().unwrap()
    else {
        panic!("unexpected log output")
    };
    assert_eq!(reason, expected, "{diagnostic:?}");
    assert_eq!(
        diagnostic.is_some_and(|text| !text.is_empty()),
        matches!(expected, StopReason::Diagnostic | StopReason::Trap)
    );
    let InspectReply::Stack { total, frames } = endpoint
        .inspect(id, InspectQuery::ThreadStack { thread, page: PAGE })
        .unwrap()
    else {
        panic!("missing stack")
    };
    assert_eq!(total, frame_count);
    assert_eq!(frames[0].site, site);
    (id, frames)
}

#[test]
fn cursor_into_over_and_out_select_recursive_activations() {
    let token = CancellationToken::default();
    let product = compile_as("self-tail.kgr", SOURCE);
    let (wire, ordinary) = function(&product, "ordinary");
    let call = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::CallDirect)
        .unwrap();
    let (call, next) = (call.start_pc, call.next_pc);
    let linked = Published::link(product, &token).unwrap();
    let entry = linked.bind_named(&ordinary).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || vm.run_named(&entry, &[Argument::Scalar(4)], &token));
    let (id, root) = stopped(&endpoint, StopReason::Pause);
    let cursor = Breakpoint {
        pc: call,
        ..root[0].site
    };
    endpoint
        .send(DebugCommand::RunToCursor(id, cursor))
        .unwrap();
    let (id, frames) = stopped(&endpoint, StopReason::RunToCursor);
    assert_eq!(frames[0].site, cursor);
    endpoint.send(DebugCommand::StepInto(id)).unwrap();
    let (id, child) = stopped(&endpoint, StopReason::Step);
    assert_eq!(child.len(), 2);
    assert_eq!(child[1].activation, root[0].activation);
    assert_ne!(child[0].activation, child[1].activation);
    endpoint
        .send(DebugCommand::RunToCursor(id, cursor))
        .unwrap();
    let (id, frames) = stopped(&endpoint, StopReason::RunToCursor);
    assert_eq!(frames[0].site, cursor);
    endpoint.send(DebugCommand::StepOver(id)).unwrap();
    let (id, frames) = stopped(&endpoint, StopReason::Step);
    assert_eq!(frames[0].activation, child[0].activation);
    assert_eq!(frames[0].site.pc, next);
    endpoint.send(DebugCommand::StepOut(id)).unwrap();
    let (id, frames) = stopped(&endpoint, StopReason::Step);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].activation, root[0].activation);
    assert_eq!(frames[0].site.pc, next);
    endpoint.send(DebugCommand::StepOut(id)).unwrap();
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    assert!(matches!(worker.join().unwrap(), Ok(Value::Scalar(10))));
}

#[test]
fn hits_precede_conditions_and_logpoints_do_not_stop() {
    let token = CancellationToken::default();
    let product = compile_as("self-tail.kgr", SOURCE);
    let (wire, ordinary) = function(&product, "ordinary");
    let linked = Published::link(product, &token).unwrap();
    let site = Breakpoint {
        image_id: linked.revision.image_id(),
        body_index: wire.index() as u32,
        pc: 0,
    };
    let entry = linked.bind_named(&ordinary).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    let mut log = BreakpointRule::new(site);
    log.hit_condition = Some(HitCondition::Every(2));
    log.condition = Some("n == 3".into());
    log.log_message = Some("depth input: {n}".into());
    let mut error = BreakpointRule::new(site);
    error.hit_condition = Some(HitCondition::Equal(3));
    error.condition = Some("missing == 1".into());
    let mut interpolation = BreakpointRule::new(site);
    interpolation.hit_condition = Some(HitCondition::Equal(5));
    interpolation.log_message = Some("{missing}".into());
    endpoint
        .send(DebugCommand::SetBreakpointRules(vec![
            log,
            error,
            interpolation,
        ]))
        .unwrap();
    let mut invalid = BreakpointRule::new(site);
    invalid.condition = Some("n = 0".into());
    assert!(matches!(
        endpoint.send(DebugCommand::SetBreakpointRules(vec![invalid])),
        Err(DebugError::Evaluation(_))
    ));
    let worker = thread::spawn(move || vm.run_named(&entry, &[Argument::Scalar(4)], &token));
    assert_eq!(
        endpoint.recv().unwrap(),
        DebugEvent::Output {
            site,
            text: "depth input: 3".into()
        }
    );
    for depth in [3, 5] {
        let (id, frames) = stopped(&endpoint, StopReason::Diagnostic);
        assert_eq!(frames.len(), depth);
        let evaluate = |expression: &str| {
            endpoint.inspect(
                id,
                InspectQuery::Evaluate {
                    depth: depth - 1,
                    expression: expression.into(),
                },
            )
        };
        assert!(matches!(evaluate("n + 1"), Ok(InspectReply::Evaluated(value)) if value == "5"));
        assert!(matches!(evaluate("n = 0"), Err(DebugError::Evaluation(_))));
        endpoint.send(DebugCommand::Continue(id)).unwrap();
    }
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    assert!(matches!(worker.join().unwrap(), Ok(Value::Scalar(10))));
}

#[test]
fn trap_before_first_dispatch_publishes_only_the_new_frames_coordinates() {
    let token = CancellationToken::default();
    let product = compile_as("self-tail.kgr", SOURCE);
    let (_, ordinary) = function(&product, "ordinary");
    let linked = Published::link(product, &token).unwrap();
    let slot = linked.function_ref(&ordinary).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
    let worker = thread::spawn(move || {
        vm.with_execution([0, 0], &token, |exec| {
            let (index, body) = exec.image.code.direct_target(slot).unwrap();
            exec.enter(slot, &[Argument::Scalar(9)]).unwrap();
            exec.debug_boundary(body, body.exec_pc(0)).unwrap();
            // Reproduce the interval between child admission and completion of
            // capture materialization. Even plausible bytes are not evidence.
            exec.enter_body(index, Some(body), None, None, &[Argument::Scalar(7)])
                .unwrap();
            exec.debug_trap(&Fault::AllocationFailure, 0);
        });
    });
    let (id, frames) = stopped(&endpoint, StopReason::Trap);
    assert_eq!(frames.len(), 2);
    let locals = |depth| endpoint.inspect(id, InspectQuery::Locals { depth, page: PAGE });
    let evaluate = |depth| {
        endpoint.inspect(
            id,
            InspectQuery::Evaluate {
                depth,
                expression: "n".into(),
            },
        )
    };
    assert_eq!(locals(0).unwrap_err(), DebugError::Unavailable);
    assert_eq!(evaluate(0).unwrap_err(), DebugError::Unavailable);
    assert!(
        variables(locals(1).unwrap())
            .iter()
            .any(|value| value.name == "n" && value.value == "9")
    );
    assert!(matches!(evaluate(1), Ok(InspectReply::Evaluated(value)) if value == "9"));
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    worker.join().unwrap();
}

#[test]
fn trap_keeps_the_failing_banks_read_only_and_propagates_once() {
    let token = CancellationToken::default();
    let product = compile_as("self-tail.kgr", SOURCE);
    let (_, trapped) = function(&product, "trapped");
    let linked = Published::link(product, &token).unwrap();
    let entry = linked.bind_named(&trapped).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
    let worker = thread::spawn(move || {
        vm.run_named(&entry, &[Argument::Scalar(2), Argument::Scalar(0)], &token)
    });
    let (id, frames) = stopped(&endpoint, StopReason::Trap);
    assert_eq!(frames.len(), 3);
    let locals = variables(
        endpoint
            .inspect(
                id,
                InspectQuery::Locals {
                    depth: 0,
                    page: PAGE,
                },
            )
            .unwrap(),
    );
    assert!(locals.iter().all(|var| !var.writable));
    assert_eq!(
        endpoint
            .inspect(
                id,
                InspectQuery::SetVariable {
                    target: locals[0].handle,
                    value: EditValue::Scalar("1".into())
                }
            )
            .unwrap_err(),
        DebugError::ReadOnly
    );
    assert_eq!(
        endpoint.send(DebugCommand::StepInto(id)),
        Err(DebugError::ReadOnly)
    );
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    let Err(error) = worker.join().unwrap() else {
        panic!("fault swallowed")
    };
    assert!(matches!(error.fault, Fault::Numeric(_)));
    assert_eq!(error.location.unwrap().pc, frames[0].site.pc);
}
