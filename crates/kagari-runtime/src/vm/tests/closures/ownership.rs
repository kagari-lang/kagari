//! Exercise linked tags through real actor entry, reload and collection.
//! A declined machine entry leaves only the exact definition to retain.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use kagari_base::cancellation::CancellationToken;

use crate::{
    code::{
        Bindings, Published,
        tests::projection::{ProjectionOnly, link_projected},
    },
    compact::jit::{JitMode, JitPreparationConfig},
    vm::{Argument, RuntimeLimits, SharedProgram, TypedRoot, Vm, tests::assert_idle},
};

use super::{SOURCE, URI, compile_as, identity, invoke, patch, rooted};

fn tag(vm: &Vm, closure: &TypedRoot) -> u16 {
    let rooted = vm.heap.root_slot(closure.root()).unwrap();
    // SAFETY: this actor's typed root keeps its exact closure alive.
    let tag = unsafe { vm.heap.layout_tag(rooted) }.unwrap();
    assert!((1..u16::MAX).contains(&tag));
    tag
}

#[test]
fn releasing_one_generation_cannot_orphan_other_live_closures() {
    let cancel = CancellationToken::default();
    let released = Arc::new(AtomicBool::new(false));
    let product = compile_as(URI, SOURCE);
    let ids = ["make", "invoke"].map(|name| identity(&product, name));
    let config = JitPreparationConfig::new(
        JitMode::Eager,
        Arc::new(ProjectionOnly(Arc::clone(&released))),
        false,
    );
    let first = Published::link_initial(product, Bindings::default(), &config, &cancel).unwrap();
    let root = Arc::downgrade(&first.revision);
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
    assert!(
        released.load(Ordering::SeqCst),
        "no machine entry was installed"
    );
    let receiver = one.heap.root_slot(older.root()).unwrap();
    // SAFETY: older roots this generated callable in the first actor.
    let owner = unsafe {
        one.heap
            .generated_target(receiver, one.view.revision.image_id())
    }
    .unwrap();
    let retired = Arc::downgrade(&owner.body.unit);

    let source = SOURCE
        .replacen("value + 10", "value + 20", 1)
        .replace("helper(total) + bias", "helper(total) - bias")
        // Reproject a dynamic consumer too, so both definitions have
        // a real dispatch guard while the older closure stays alive.
        .replace("callable(delta)", "callable(delta) + 0");
    let next = patch::edit(&shared.committed(), URI, SOURCE, &source, &cancel);
    shared.publish(next).unwrap();
    let fresh = create(&mut one, 100, 4);
    assert_ne!(tag(&one, &fresh), old_tag);
    // Both old bodies must retain addition and see the new helper.
    invoke(&mut one, &call, &older, 1, 34);
    invoke(&mut two, &call, &peer, 2, 67);
    invoke(&mut one, &call, &fresh, 1, 117);
    assert!(
        root.upgrade().is_none(),
        "both actors adopted the successor"
    );
    drop(peer);
    // SAFETY: both actors are idle and their remaining roots are external.
    unsafe { two.heap.collect(&[]) }.unwrap();
    retired
        .upgrade()
        .expect("older still owns the unit")
        .on_unit_release(|| panic!("retiring first closure unit"));
    drop(older);

    // The earlier target releases its final owner while the next is live.
    let failure = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: fresh is the only surviving external root in this actor.
        unsafe { one.heap.collect(&[]) }.unwrap();
    }))
    .expect_err("the owner must be released before reclamation");
    assert_eq!(
        failure.downcast_ref::<&str>(),
        Some(&"retiring first closure unit")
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
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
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
    // The admitted capture and shared scalar cell transfer complete values
    // without temporary wrappers, even when the backend declines the body.
    vm.heap.fail_object_allocation = true;
    invoke(&mut vm, &call, &closure, 2, 28);
    assert!(vm.heap.fail_object_allocation);
    assert_idle(vm.dedicated.as_deref().unwrap());
    // SAFETY: the callable is still rooted. No reference into the heap
    // survives a collection, only its stable slot.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    invoke(&mut vm, &call, &closure, 1, 35);
    assert!(vm.heap.fail_object_allocation);
    // SAFETY: both writes target the original live shared cell.
    assert_eq!(unsafe { vm.heap.scalars(cell) }.unwrap(), &[10, 2]);
}
