//! Exercise linked tags through real actor entry, reload and collection.
//! The backend owns a release hook and declines every machine entry.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;

use crate::{
    code::{
        Bindings, StagedProgram,
        tests::projection::{ProjectionOnly, link_projected},
    },
    compact::jit::JitPreparationConfig,
    vm::{
        Argument, Fault, GcError, RuntimeLimits, SharedProgram, TypedRoot, Vm, tests::assert_idle,
    },
};

use super::{SOURCE, URI, compile_as, compile_draft, identity, invoke, rooted};

fn tag(vm: &Vm, closure: &TypedRoot) -> u16 {
    let rooted = vm.heap.root_slot(closure.root()).unwrap();
    // SAFETY: this actor's typed root keeps its exact closure alive.
    let tag = unsafe { vm.heap.layout_tag(rooted) }.unwrap();
    if EXECUTION_CANCELLATION {
        assert_eq!(tag, 0);
    } else {
        assert!((1..u16::MAX).contains(&tag));
    }
    tag
}

#[test]
fn releasing_one_generation_cannot_orphan_other_live_closures() {
    let cancel = CancellationToken::default();
    let armed = Arc::new(AtomicBool::new(false));
    let product = compile_as(URI, SOURCE);
    let ids = ["make", "invoke"].map(|name| identity(&product, name));
    let config = JitPreparationConfig {
        backend: Some(Arc::new(ProjectionOnly(Arc::clone(&armed)))),
        ..Default::default()
    };
    let first =
        StagedProgram::link_initial(product, Bindings::default(), &config, &cancel).unwrap();
    let retired = Arc::downgrade(&first.image.code);
    let [make, call] = ids.map(|id| first.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(first));
    let mut one = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut two = Vm::actor(shared.clone(), RuntimeLimits::default());
    let create = |vm: &mut Vm, initial, bias| {
        let args = [initial, bias].map(Argument::Scalar);
        rooted(vm.run_named(&make, &args, &cancel).unwrap())
    };
    let older = create(&mut one, 10, 3);
    let peer = create(&mut two, 40, 5);
    let old_tag = tag(&one, &older);
    assert_eq!(tag(&two, &peer), old_tag);

    let source = SOURCE
        .replacen("value + 10", "value + 20", 1)
        .replace("helper(total) + bias", "helper(total) - bias");
    let next = shared
        .prepare(&cancel, |_| Ok(compile_draft(URI, &source, &cancel)))
        .unwrap();
    shared.publish(next).unwrap();
    let fresh = create(&mut one, 100, 4);
    assert_eq!(tag(&one, &fresh) == old_tag, EXECUTION_CANCELLATION);
    // Both old bodies must retain addition and see the new helper.
    invoke(&mut one, &call, &older, 1, 34);
    invoke(&mut two, &call, &peer, 2, 67);
    invoke(&mut one, &call, &fresh, 1, 117);
    drop(peer);
    // SAFETY: both actors are idle and their remaining roots are external.
    unsafe { two.heap.collect(&[]) }.unwrap();
    assert!(retired.upgrade().is_some());
    drop(older);

    // The earlier target releases its final owner while the next is live.
    armed.store(true, Ordering::SeqCst);
    let failure = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: fresh is the only surviving external root in this actor.
        unsafe { one.heap.collect(&[]) }.unwrap();
    }))
    .expect_err("the owner must be released before reclamation");
    assert_eq!(
        failure.downcast_ref::<&str>(),
        Some(&"retiring first closure image")
    );
    assert!(retired.upgrade().is_none());
    invoke(&mut one, &call, &fresh, 1, 118);
    // SAFETY: the actor is idle, and fresh still roots the new instance.
    unsafe { one.heap.collect(&[]) }.unwrap();
    invoke(&mut one, &call, &fresh, 1, 119);
}

#[test]
fn declined_native_entries_share_the_stored_capture_and_cell_with_canonical_frames() {
    let cancel = CancellationToken::default();
    let product = compile_as(URI, SOURCE);
    let ids = ["capture_layout", "invoke"].map(|name| identity(&product, name));
    let image = link_projected(product, &cancel).unwrap();
    let [make, call] = ids.map(|id| image.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
    let closure = rooted(
        vm.run_named(&make, &[Argument::Scalar(7)], &cancel)
            .unwrap(),
    );
    let receiver = vm.heap.root_slot(closure.root()).unwrap();
    // SAFETY: the typed closure root owns both its shared cell and Item.
    // A VM fallback must not write wrapper pointers into the native tail.
    let cell = unsafe {
        assert_eq!(vm.heap.scalars(receiver).unwrap(), &[3]);
        let &[cell, item] = vm.heap.refs(receiver).unwrap() else {
            panic!("missing captured roots")
        };
        assert_eq!(vm.heap.scalars(item).unwrap(), &[7]);
        assert_eq!(vm.heap.scalars(cell).unwrap(), &[7, 0]);
        cell
    };
    // Admission succeeds. Materializing the immutable capture then
    // fails in the child, before the first write to the shared cell.
    vm.heap.fail_object_allocation = true;
    let Err(error) = vm.run_named(
        &call,
        &[Argument::Ref(&closure), Argument::Scalar(2)],
        &cancel,
    ) else {
        panic!("capture allocation must fail");
    };
    assert!(matches!(
        error.fault,
        Fault::Heap(GcError::AllocationFailure)
    ));
    let location = error.location.expect("entered closure");
    let body = vm.active.code.body(location.body).unwrap();
    assert!(body.stored_captures().is_some());
    assert_eq!(location.pc, body.word_pc(body.entry_pc));
    assert_idle(vm.dedicated.as_deref().unwrap());
    vm.heap.collect_after_next_allocation();
    invoke(&mut vm, &call, &closure, 2, 28);
    // SAFETY: the callable is still rooted. No reference into the heap
    // survives a collection, only its stable slot.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    invoke(&mut vm, &call, &closure, 1, 35);
    // SAFETY: both writes target the original live shared cell.
    assert_eq!(unsafe { vm.heap.scalars(cell) }.unwrap(), &[10, 2]);
}
