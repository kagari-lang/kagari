#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod threads;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    heap::GcError,
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm,
        debug::{DebugPoint, DebugTarget, Step, StepMode},
        driver::DriveStatus,
        publication::SharedProgram,
    },
};

use super::{assert_scalar_outcome, compile, link, patch, run_root, sources};

const URI: &str = "compact-kernel-async-debugger.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-async-debugger.kgr");

#[test]
fn component_watches_admit_the_whole_value_and_keep_watch_only_edges() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let (initial, [components]) = link(product, ["components"], &cancel);
    let limits = RuntimeLimits {
        max_heap_bytes: 4096,
        ..RuntimeLimits::default()
    };
    let mut vm = Vm::actor(Arc::new(SharedProgram::new(initial)), limits);
    let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        &mut vm,
        &components,
        &[Argument::Ref(&gate), Argument::Scalar(11)],
        &cancel,
    );
    let task = vm.start_task(&future).unwrap();
    let child = vm.heap.upcoming_tail_bytes(0, 1).unwrap();
    let total = child + vm.heap.upcoming_tail_bytes(2, 0).unwrap();
    let mut running = None;
    let mut observe = |point: &mut DebugPoint<'_, '_>| {
        if point.opcode() == Opcode::Await {
            // Exceed the heap without letting a previous observation root the array.
            for _ in 0..=limits.max_heap_bytes / total {
                drop(point.watch(0, "pair").unwrap());
            }
            running = Some(point.watch(0, "pair").unwrap());
        }
    };
    assert_eq!(
        vm.drive_observed(&mut observe, None).unwrap(),
        DriveStatus::Waiting
    );
    // SAFETY: the actor is idle; the continuation and observation own roots.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let baseline = vm.heap.live_bytes();
    vm.heap.set_heap_limit(baseline + child);
    assert!(matches!(
        vm.watch_parked(&task, 0, "pair"),
        Err(Fault::Heap(GcError::LimitExceeded))
    ));
    assert_eq!(vm.heap.live_bytes(), baseline, "partial child allocation");

    vm.heap.set_heap_limit(baseline + total);
    let garbage = vm.heap.alloc_leaf(0, &[0]).unwrap();
    // SAFETY: all actor roots are registered; only the new leaf is discarded.
    unsafe { vm.heap.leave_pending_sweep(garbage) };
    assert_eq!(vm.heap.live_bytes(), baseline + child);
    let parked = vm.watch_parked(&task, 0, "pair").unwrap();
    assert_eq!(vm.heap.live_bytes(), baseline + total);
    vm.heap.set_heap_limit(limits.max_heap_bytes);
    let empty = vm.watch_parked(&task, 0, "selection").unwrap();
    let empty = vm.heap.root_slot(empty.root().unwrap().root()).unwrap();
    // SAFETY: the selected empty case needs no edge from the Full alternative.
    assert_eq!(unsafe { vm.heap.layout_tag(empty) }.unwrap(), 0);
    assert!(done.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert_scalar_outcome(&task, 18);
    // SAFETY: the two independent observations outlive the retired frame.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let arrays = [running.unwrap(), parked].map(|watch| {
        let pair = vm.heap.root_slot(watch.root().unwrap().root()).unwrap();
        // SAFETY: the watch roots the tuple and its two children throughout.
        unsafe {
            let &[id, array] = vm.heap.refs(pair).unwrap() else {
                panic!("expected an Id and an array");
            };
            assert_eq!(vm.heap.scalars(id).unwrap(), [11]);
            assert_eq!(vm.heap.array_scalar(array, 1), Ok(37));
            array
        }
    });
    assert_eq!(arrays[0], arrays[1]);
}

#[test]
fn compact_debugger_steps_across_roots_and_observes_an_old_await_after_reload() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let wire = product
        .instructions(super::resume_of(&product, "delayed"))
        .unwrap();
    let await_ = wire.iter().find(|op| op.opcode == Opcode::Await).unwrap();
    let (await_pc, next_pc) = (await_.start_pc, await_.next_pc);
    let (initial, [delayed]) = link(product, ["delayed"], &cancel);
    let shared = Arc::new(SharedProgram::new(initial));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let [(left, left_done), (right, right_done)] = [11, 22].map(|tag| {
        let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let future = run_root(
            &mut vm,
            &delayed,
            &[Argument::Ref(&gate), Argument::Scalar(tag)],
            &cancel,
        );
        (vm.start_task(&future).unwrap(), done)
    });

    let mut awaiting = [None, None];
    let mut first = |point: &mut DebugPoint<'_, '_>| {
        let index = usize::from(point.is_for(DebugTarget::new(&right)));
        assert!(point.is_for(DebugTarget::new([&left, &right][index])));
        assert_eq!(point.frame_count(), 1);
        assert!(point.site(1).is_none());
        let site = point.site(0).unwrap();
        assert_eq!(
            site.function,
            [&left, &right][index].admission_origin().callable.as_ref()
        );
        if point.opcode() == Opcode::Await {
            assert_eq!(site.pc, await_pc);
            let location = point.location(0).unwrap();
            assert_eq!(site.origin, location.origin.as_ref());
            assert!(awaiting[index].replace(location).is_none());
            assert!(point.watch(0, "value").unwrap().ty().is_none());
        } else if site.pc == 0 {
            assert!(point.watch(0, "watched").unwrap().ty().is_none());
        }
    };

    assert_eq!(
        vm.drive_observed(&mut first, None).unwrap(),
        DriveStatus::Waiting
    );
    let [left_await, right_await] = awaiting.map(Option::unwrap);
    for (task, observed, tag) in [(&left, &left_await, 11), (&right, &right_await, 22)] {
        let saved = vm.parked_location(task, 0).unwrap();
        assert_eq!(
            (saved.image_id, saved.epoch, saved.body, saved.pc),
            (observed.image_id, observed.epoch, observed.body, await_pc)
        );
        assert_eq!(saved.origin, observed.origin);
        let source = saved.source.unwrap();
        assert_eq!(
            &SOURCE[source.span.start as usize..source.span.end as usize],
            "pending.await"
        );
        assert!(vm.watch_parked(task, 0, "tag").unwrap().scalar::<i32>() == Some(tag));
    }

    let replacement = SOURCE
        .replace("value + 10", "value + 2000")
        .replace("helper(value) + 100", "helper(value) + 500");
    let next = patch::edit_with(
        &shared.committed(),
        URI,
        SOURCE,
        &replacement,
        &cancel,
        |file| sources(file, &cancel),
    );
    shared.publish(next).unwrap();
    let new_epoch = shared.snapshot().epoch();
    let new_image = shared.snapshot().image_id();
    assert_ne!(
        (new_image, new_epoch),
        (left_await.image_id, left_await.epoch)
    );
    // SAFETY: no running Scratch or debugger snapshot holds the managed local.
    // Its only owner is the verified parked Watch retention.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let parked = vm
        .watch_parked(&left, 0, "watched")
        .unwrap()
        .root()
        .expect("watch-only local was lost while parked")
        .root()
        .clone();
    let watched_slot = vm.heap.root_slot(&parked).unwrap();
    drop(parked);

    let mut step = Step::new(DebugTarget::new(&left), StepMode::Over { frame_count: 1 });
    let mut into = None;
    let mut out = None;
    let mut stepped = None;
    let mut watched = None;
    let mut call_pc = None;
    let mut entered = false;
    let mut returned = false;
    let mut replacement = |point: &mut DebugPoint<'_, '_>| {
        if step.observe(point) {
            assert!(point.is_for(DebugTarget::new(&left)));
            assert!(stepped.replace(point.location(0).unwrap()).is_none());
        }
        if point.is_for(DebugTarget::new(&right)) {
            return;
        }
        assert!(point.is_for(DebugTarget::new(&left)));
        let site = point.site(0).unwrap();
        if into
            .as_mut()
            .is_some_and(|step: &mut Step<'_>| step.observe(point))
        {
            assert!(!entered);
            entered = true;
            assert_eq!(site.function.declaration.name(), Some("helper"));
            assert_eq!((site.image_id, site.epoch), (new_image, new_epoch));
            let caller = point.site(1).unwrap();
            assert_eq!(
                (caller.image_id, caller.epoch, caller.body, Some(caller.pc)),
                (
                    left_await.image_id,
                    left_await.epoch,
                    left_await.body,
                    call_pc
                )
            );
            out = Some(Step::new(
                DebugTarget::new(&left),
                StepMode::Out {
                    frame_count: point.frame_count(),
                },
            ));
        } else if out.as_mut().is_some_and(|step| step.observe(point)) {
            assert!(!returned);
            returned = true;
            assert_eq!(
                (site.image_id, site.epoch, site.body),
                (left_await.image_id, left_await.epoch, left_await.body)
            );
            assert!(site.pc > call_pc.unwrap());
        } else if point.frame_count() == 1 && point.opcode() == Opcode::CallDirect {
            assert_eq!(site.function, left.admission_origin().callable.as_ref());
            assert!(call_pc.replace(site.pc).is_none());
            assert_eq!(point.watch(0, "value").unwrap().scalar::<i32>(), Some(7));
            let root = point
                .watch(0, "watched")
                .unwrap()
                .root()
                .expect("watch-only local was lost after resuming")
                .root()
                .clone();
            watched = Some(root);
            into = Some(Step::new(DebugTarget::new(&left), StepMode::Into));
        }
    };
    assert!(right_done.complete(Value::Scalar(5)).unwrap());
    assert_eq!(
        vm.drive_observed(&mut replacement, None).unwrap(),
        DriveStatus::Waiting
    );
    assert_scalar_outcome(&right, 2105);
    assert!(left.outcome().is_none());
    assert!(left_done.complete(Value::Scalar(7)).unwrap());
    assert_eq!(
        vm.drive_observed(&mut replacement, None).unwrap(),
        DriveStatus::Idle
    );
    assert_scalar_outcome(&left, 2107);
    assert!(entered && returned);
    let stepped = stepped.expect("right must not consume left's pending step");
    assert_eq!(
        (stepped.image_id, stepped.epoch, stepped.body, stepped.pc),
        (
            left_await.image_id,
            left_await.epoch,
            left_await.body,
            next_pc
        )
    );
    assert_eq!(
        stepped.source.map(|source| source.fingerprint),
        left_await.source.map(|source| source.fingerprint)
    );
    assert!(vm.parked_location(&left, 0).is_none());

    // SAFETY: the callback's independent root is the only holder after retirement.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let root = watched.unwrap();
    let slot = vm.heap.root_slot(&root).unwrap();
    assert_eq!(slot, watched_slot);
    // SAFETY: the verified [i32] local is the array built by the fixture.
    unsafe {
        assert_eq!(vm.heap.array_len(slot), Ok(2));
        assert_eq!(vm.heap.array_scalar(slot, 0), Ok(11));
        assert_eq!(vm.heap.array_scalar(slot, 1), Ok(37));
    }
}
