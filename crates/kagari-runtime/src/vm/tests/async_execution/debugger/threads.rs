use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{verify::VerifiedCompactProgram, word::Opcode};
use kagari_exec::heap::ArrayKind;
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use rstest::rstest;

use super::{SOURCE, URI, assert_scalar_outcome, compile, link, run_root};
#[cfg(feature = "gc-stress")]
use crate::vm::tests::{stress_collections, stress_every_poll};
use crate::{
    debugger::{
        Breakpoint, DebugCommand, DebugEndpoint, DebugError, DebugEvent, EditValue, InspectHandle,
        InspectQuery, InspectReply, MAX_HANDLES, MAX_PAGE, MAX_RESPONSE_BYTES, Page, StackFrame,
        StopId, StopReason, ThreadId, ThreadKind, ThreadState, Variable,
    },
    host::HostError,
    native::binding::NativeFault,
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm,
        driver::DriveStatus,
        tests::{function, resume_of},
    },
};

const PAGE: Page = Page {
    start: 0,
    count: 16,
};

fn stop(endpoint: &DebugEndpoint, at: Breakpoint, why: StopReason) -> (StopId, ThreadId) {
    let DebugEvent::Stopped {
        id,
        thread,
        reason,
        site,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("expected a stop")
    };
    assert_eq!((site, reason), (at, why));
    (id, thread)
}

fn stack(endpoint: &DebugEndpoint, id: StopId, thread: ThreadId) -> Vec<StackFrame> {
    let InspectReply::Stack { total, frames } = endpoint
        .inspect(id, InspectQuery::ThreadStack { thread, page: PAGE })
        .unwrap()
    else {
        panic!("expected stack")
    };
    assert_eq!(frames.len(), total);
    frames
}

fn variables(endpoint: &DebugEndpoint, id: StopId, query: InspectQuery) -> Vec<Variable> {
    let InspectReply::Variables { variables, .. } = endpoint.inspect(id, query).unwrap() else {
        panic!("expected variables")
    };
    variables
}

fn children(parent: InspectHandle) -> InspectQuery {
    InspectQuery::Children {
        parent,
        page: PAGE,
        invoke_getters: true,
    }
}

#[test]
fn late_listen_publishes_the_entire_restored_chain_before_an_await_failure() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let body = resume_of(&product, "components");
    let pc = product
        .instructions(body)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::Await)
        .unwrap()
        .start_pc;
    let (image, [counted]) = link(product, ["counted"], &cancel);
    let at = Breakpoint {
        image_id: image.revision.image_id(),
        body_index: body.index() as u32,
        pc,
    };
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(&mut vm, &counted, &[Argument::Ref(&gate)], &cancel);
    let task = vm.start_task(&future).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);

    // No debug run was saved and no parked stack request creates one.
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
    assert!(done.fail(HostError::new("gate failed")));
    let worker = thread::spawn(move || vm.drive_watched(None).unwrap());
    let (id, thread) = stop(&endpoint, at, StopReason::Trap);
    assert_eq!(stack(&endpoint, id, thread).len(), 2);
    let locals = |depth| variables(&endpoint, id, InspectQuery::Locals { depth, page: PAGE });
    assert!(locals(0).iter().any(|v| v.name == "tag" && v.value == "11"));
    let caller = locals(1);
    let effects = caller.iter().find(|v| v.name == "effects").unwrap();
    assert_eq!(
        variables(&endpoint, id, children(effects.handle))[0].value,
        "1"
    );
    assert!(task.outcome().is_none());
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    assert_eq!(worker.join().unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    let Err(error) = outcome.as_ref() else {
        panic!("expected the original gate failure")
    };
    assert!(
        matches!(&error.fault, Fault::Native(NativeFault::Host(e)) if e.message() == "gate failed")
    );
    assert_eq!(error.location.as_ref().unwrap().pc, pc);
}

#[rstest]
#[case::packs(64, MAX_RESPONSE_BYTES / 64 - size_of::<Variable>() - 32)]
#[case::names(MAX_HANDLES + 1, 8)]
fn parked_locals_bound_pack_bytes_and_visible_name_scratch_on_unlimited_heaps(
    #[case] count: usize,
    #[case] width: usize,
) {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let body = resume_of(&product, "components");
    let mut draft = product.program().clone();
    let locals = &mut draft.functions[body.index()].debug.locals;
    let pair = locals
        .iter()
        .find(|local| local.name == "pair")
        .unwrap()
        .clone();
    // One verified home with distinct names. The wide page fits its summaries
    // alone; even a one-row page must bound scratch for the many-name case.
    *locals = (0..count)
        .map(|i| {
            let mut local = pair.clone();
            local.name = format!("{i:0width$}");
            local
        })
        .collect();
    // The caller has even more records, but only one visible name. Repeated
    // copies of its home and names that start after Await do not grow the index.
    let caller = resume_of(&product, "counted");
    let locals = &mut draft.functions[caller.index()].debug.locals;
    let effects = locals.iter().find(|v| v.name == "effects").unwrap().clone();
    let result = locals.iter().find(|v| v.name == "result").unwrap().clone();
    *locals = vec![effects; MAX_HANDLES + 1];
    locals.extend((0..=MAX_HANDLES).map(|i| {
        let mut inactive = result.clone();
        inactive.name = format!("inactive{i}");
        inactive
    }));
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let (image, [counted, helper]) = link(product, ["counted", "helper"], &cancel);
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    assert_eq!(vm.heap.upcoming_tail_bytes(2, 0).unwrap(), 0);
    let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(&mut vm, &counted, &[Argument::Ref(&gate)], &cancel);
    let task = vm.start_task(&future).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || {
        vm.run_named(&helper, &[Argument::Scalar(1)], &cancel)
            .unwrap();
        assert!(done.complete(Value::Scalar(7)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert_scalar_outcome(&task, 118);
    });
    let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
        panic!("expected pause")
    };
    let InspectReply::Threads { threads, .. } =
        endpoint.inspect(id, InspectQuery::Threads(PAGE)).unwrap()
    else {
        panic!("expected threads")
    };
    let query = |depth, count| InspectQuery::ThreadLocals {
        thread: threads[1].id,
        depth,
        page: Page { start: 0, count },
    };
    let rows = if count <= MAX_PAGE { count } else { 1 };
    assert!(matches!(
        endpoint.inspect(id, query(0, rows)),
        Err(DebugError::Budget)
    ));
    if rows > 1 {
        let small = variables(&endpoint, id, query(0, rows - 1));
        assert_eq!(small.len(), rows - 1);
        assert_eq!(small[0].children, 2);
    }
    let caller = variables(&endpoint, id, query(1, 16));
    assert_eq!(caller.len(), 1);
    assert_eq!(caller[0].name, "effects");
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    worker.join().unwrap();
}

#[rstest]
#[case::into(DebugCommand::StepInto, 0, 0)]
#[case::over(DebugCommand::StepOver, 1, 1)]
#[case::out(DebugCommand::StepOut, 0, 1)]
fn live_stop_collects_during_parked_materialization_and_resumes_the_same_await_once(
    #[case] step: fn(StopId) -> DebugCommand,
    #[case] origin: usize,
    #[case] target: usize,
) {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    // Indexed by saved depth: the callee waits on a gate, its caller on the callee.
    let sites = ["components", "counted"].map(|name| {
        let body = resume_of(&product, name);
        let awaited = product
            .instructions(body)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::Await)
            .unwrap();
        (body.index() as u32, awaited.start_pc, awaited.next_pc)
    });
    let helper_body = function(&product, "helper").0;
    let (image, [counted, running, helper]) =
        link(product, ["counted", "running", "helper"], &cancel);
    let image_id = image.revision.image_id();
    let sites = sites.map(|(body_index, start, next)| {
        [start, next].map(|pc| Breakpoint {
            image_id,
            body_index,
            pc,
        })
    });
    let at = sites[origin][0];
    let helper_entry = Breakpoint {
        image_id,
        body_index: helper_body.index() as u32,
        pc: 0,
    };
    // Unbounded heaps deliberately omit upcoming allocation charges.
    let limits = RuntimeLimits {
        max_heap_bytes: 4096,
        ..RuntimeLimits::default()
    };
    let mut vm = Vm::dedicated(image.revision, limits);
    let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(&mut vm, &counted, &[Argument::Ref(&gate)], &cancel);
    let task = vm.start_task(&future).unwrap();
    drop((future, gate));
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpoints(vec![at, helper_entry]))
        .unwrap();
    let worker = thread::spawn(move || {
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        // SAFETY: idle between drives. The watch-only array is reachable solely
        // through the registered parked chain, not through any test root.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        let baseline = vm.heap.live_bytes();
        let array = vm.heap.upcoming_array_bytes(ArrayKind::I32, 2).unwrap();
        let pack =
            vm.heap.upcoming_tail_bytes(0, 1).unwrap() + vm.heap.upcoming_tail_bytes(2, 0).unwrap();
        // Room for exactly one materialized (Id, [i32]). Each subsequent
        // expansion must collect the previous copy while `live` is bank-only.
        let limit = baseline + array + pack;
        // Promote a temporary root, then drop it. The array alone still fits,
        // but the first pack needs a full trace: a minor cannot reclaim it.
        let garbage = vm.heap.alloc_leaf(0, &[0]).unwrap();
        // SAFETY: Scratch is idle and the temporary leaf is still live.
        unsafe { vm.heap.collect(&[garbage]) }.unwrap();
        assert!(vm.heap.live_bytes() > baseline);
        assert!(vm.heap.live_bytes() + array <= limit);
        vm.heap.set_heap_limit(limit);
        #[cfg(feature = "gc-stress")]
        stress_every_poll(&mut vm.heap);
        let result = vm
            .run_named(&running, &[Argument::Scalar(23)], &cancel)
            .unwrap();
        assert!(matches!(result, Value::Scalar(52)));
        assert_eq!(vm.heap.live_bytes(), limit);
        #[cfg(feature = "gc-stress")]
        assert!(stress_collections(&vm.heap) >= 4);
        vm.heap.set_heap_limit(limits.max_heap_bytes);
        assert!(done.complete(Value::Scalar(7)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert_scalar_outcome(&task, 118);
        assert!(matches!(
            vm.run_named(&helper, &[Argument::Scalar(2)], &cancel),
            Ok(Value::Scalar(12))
        ));
    });

    let (first, task_id) = stop(&endpoint, at, StopReason::Breakpoint);
    assert!(matches!(task_id.kind(), ThreadKind::Task(_)));
    let activation = stack(&endpoint, first, task_id)[0].activation;
    endpoint.send(step(first)).unwrap();
    let (id, sync) = stop(&endpoint, helper_entry, StopReason::Breakpoint);
    assert!(matches!(sync.kind(), ThreadKind::Sync(_)));
    assert_eq!(stack(&endpoint, id, sync).len(), 2);
    for (start, thread, state) in [
        (0, sync, ThreadState::Active),
        (1, task_id, ThreadState::Waiting),
    ] {
        let InspectReply::Threads { total, threads } = endpoint
            .inspect(id, InspectQuery::Threads(Page { start, count: 1 }))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!((total, threads.len()), (2, 1));
        assert_eq!((threads[0].id, threads[0].state), (thread, state));
    }
    let saved = stack(&endpoint, id, task_id);
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[origin].activation, activation);
    assert_ne!(saved[0].activation, saved[1].activation);
    assert_eq!([saved[0].site, saved[1].site], sites.map(|pair| pair[0]));
    let locals = |thread, depth| InspectQuery::ThreadLocals {
        thread,
        depth,
        page: PAGE,
    };
    let active = variables(&endpoint, id, locals(sync, 1));
    let live = active.iter().find(|v| v.name == "live").unwrap().handle;
    let parked = variables(&endpoint, id, locals(task_id, 0));
    assert!(parked.iter().all(|v| !v.writable));
    let pair = parked.iter().find(|v| v.name == "pair").unwrap();
    assert_eq!(pair.children, 2);
    let parts = variables(&endpoint, id, children(pair.handle));
    assert_eq!(parts.len(), 2);
    let array = parts[1].handle;
    let elements = variables(&endpoint, id, children(array));
    assert_eq!((&*elements[0].value, &*elements[1].value), ("11", "37"));
    for target in [pair.handle, array, elements[0].handle] {
        assert!(matches!(
            endpoint.inspect(
                id,
                InspectQuery::SetVariable {
                    target,
                    value: EditValue::Scalar("0".into())
                }
            ),
            Err(DebugError::ReadOnly)
        ));
    }
    assert_eq!(variables(&endpoint, id, children(live))[1].value, "19");
    assert_eq!(variables(&endpoint, id, children(array))[0].value, "11");
    let big = Page {
        start: 0,
        count: MAX_PAGE + 1,
    };
    for query in [
        InspectQuery::Threads(big),
        InspectQuery::ThreadStack {
            thread: task_id,
            page: big,
        },
        InspectQuery::ThreadLocals {
            thread: task_id,
            depth: 0,
            page: big,
        },
    ] {
        assert!(matches!(
            endpoint.inspect(id, query),
            Err(DebugError::Budget)
        ));
    }
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    let (resumed, selected) = stop(&endpoint, sites[target][1], StopReason::Step);
    assert_eq!(selected, task_id);
    assert_eq!(
        stack(&endpoint, resumed, selected)[0].activation,
        saved[target].activation
    );
    assert!(matches!(
        endpoint.inspect(resumed, children(array)),
        Err(DebugError::StaleHandle)
    ));
    endpoint.send(DebugCommand::Continue(resumed)).unwrap();
    let (last, new_sync) = stop(&endpoint, helper_entry, StopReason::Breakpoint);
    assert_ne!(new_sync, sync);
    assert!(matches!(
        endpoint.inspect(last, InspectQuery::Threads(PAGE)),
        Ok(InspectReply::Threads { total: 1, .. })
    ));
    for thread in [sync, task_id] {
        assert!(matches!(
            endpoint.inspect(last, InspectQuery::ThreadStack { thread, page: PAGE }),
            Err(DebugError::Unavailable)
        ));
    }
    endpoint.send(DebugCommand::Continue(last)).unwrap();
    worker.join().unwrap();
}
