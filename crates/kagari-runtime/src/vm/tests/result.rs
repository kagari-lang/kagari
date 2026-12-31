use crate::code::tests::patch;
use std::{slice, sync::Arc};

use kagari_core_source::include_foundation;

use super::{
    Argument, CallFrame, CancellationToken, CheckedCompilation, Execution, Fault, FunctionRef,
    GcError, GcHeap, MirLoweringOptions, Opcode, Published, RuntimeLimits, Scratch, SemanticDb,
    SharedProgram, SourceFile, SourceSnapshot, TypedRoot, Value, VerifiedCompactProgram, Vm,
    assert_idle, compact_emit, link_core_fixture, lower_program, wire,
};

const RESULT: &str = include_str!("../../../../kagari-compiler/tests/fixtures/compact-result.kgr");
const CONVERSION: &str =
    include_str!("../../../tests/fixtures/execution/authored-result-conversion.kgr");

fn sources(main: Arc<SourceFile>, cancel: &CancellationToken) -> SourceSnapshot {
    include_foundation(SourceSnapshot::single_file(main), cancel).unwrap()
}

fn fixture(source: &str, cancel: &CancellationToken) -> Published {
    let main = Arc::new(SourceFile::new("compact-result.kgr", source));
    let root = main.id();
    let sources = sources(main, cancel);
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let product = compact_emit::emit(&mir, cancel).unwrap();
    let bytes = wire::encode(&product, cancel).unwrap();
    let decoded = wire::decode(&bytes, cancel).unwrap();
    link_core_fixture(
        VerifiedCompactProgram::new(decoded, cancel).unwrap(),
        cancel,
    )
}

fn entry(image: &Published, name: &str) -> FunctionRef {
    image
        .revision
        .resolve_named(&image.bind_export(name).unwrap())
        .unwrap()
}

fn rooted(value: Value) -> TypedRoot {
    let Value::Ref(value) = value else {
        panic!("expected a Result object")
    };
    value
}

fn assert_payload(heap: &GcHeap, result: &TypedRoot, ordinal: u16, payload: u64) {
    let slot = heap.root_slot(&result.root).unwrap();
    // SAFETY: the supplied Result lease belongs to this heap and is live.
    unsafe {
        assert_eq!(heap.layout_tag(slot).unwrap(), ordinal);
        assert_eq!(heap.value_scalars(slot, &mut 0).unwrap(), [payload]);
    }
}

#[test]
fn propagated_results_survive_reload_and_gc_without_retaining_retired_code() {
    let cancel = CancellationToken::default();
    let image = fixture(RESULT, &cancel);
    let named = image.bind_export("propagate").unwrap();
    let retired = Arc::downgrade(&image.revision);
    let shared = Arc::new(SharedProgram::new(image));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let old = rooted(
        vm.run_named(&named, &[Argument::Scalar(1)], &cancel)
            .unwrap(),
    );
    assert_payload(&vm.heap, &old, 1, 42);
    assert_eq!(
        vm.heap.root_slot(&old.root).unwrap().is_inline(),
        cfg!(target_pointer_width = "64")
    );
    if cfg!(target_pointer_width = "64") {
        assert_eq!(vm.heap.live_bytes(), 0);
    }

    let next = patch::edit_with(
        &shared.committed(),
        "compact-result.kgr",
        RESULT,
        &RESULT.replace("Err(42)", "Err(77)"),
        &cancel,
        |file| sources(file, &cancel),
    );
    shared.publish(next).unwrap();
    let [good, current] = [0, 1].map(|fail| {
        rooted(
            vm.run_named(&named, &[Argument::Scalar(fail)], &cancel)
                .unwrap(),
        )
    });
    assert!(retired.upgrade().is_none());
    // SAFETY: execution is idle and each returned value has its own root.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_payload(&vm.heap, &old, 1, 42);
    assert_payload(&vm.heap, &good, 0, 2);
    assert_payload(&vm.heap, &current, 1, 77);
}

#[test]
fn propagation_converts_the_error_once_and_reports_overflow_in_from() {
    let cancel = CancellationToken::default();
    let image = fixture(CONVERSION, &cancel);
    let [propagated, rebuilt, trap] =
        ["propagated", "rebuilt", "conversion_trap"].map(|name| entry(&image, name));
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    for (entry, payload) in [(propagated, 43), (rebuilt, 42)] {
        let value = rooted(vm.run(entry, &[], &cancel).unwrap());
        assert_payload(&vm.heap, &value, 1, payload);
    }
    let Err(error) = vm.run(trap, &[], &cancel) else {
        panic!("overflow in From must trap");
    };
    assert!(matches!(error.fault, Fault::Overflow));
    assert_eq!(
        error.location.unwrap().function.declaration.name(),
        Some("from")
    );
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn explicit_try_checks_the_err_variant_before_reading_its_payload() {
    let cancel = CancellationToken::default();
    let image = fixture(CONVERSION, &cancel);
    let protocol = entry(&image, "protocol");
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let [ok, err] = [0, 1].map(|fail| {
        rooted(
            vm.run(protocol, &[Argument::Scalar(fail)], &cancel)
                .unwrap(),
        )
    });
    assert_payload(&vm.heap, &ok, 0, 2);
    assert_payload(&vm.heap, &err, 1, 42);

    // Swap in a live same-type Ok after branch selected Err. Both variants
    // have an i32 field, so a bank or width check cannot catch this swap.
    let ok_slot = vm.heap.root_slot(&ok.root).unwrap();
    let mut observed = None;
    let mut observe = |_: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        if op == Opcode::GetEnumPayloadScalar {
            observed = Some(frame.body);
            let body = image.revision.code.body(frame.body).unwrap();
            assert_eq!(body.signature.params.as_slice(), slice::from_ref(ok.ty()));
            let receiver = body.record(frame.pc).a();
            scratch.refs[frame.ref_base as usize + receiver as usize] = ok_slot;
        }
    };
    let mut scratch = Scratch::default();
    let result = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image.revision,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    }
    .run(protocol, &[Argument::Scalar(1)]);
    assert_idle(&scratch);
    let Err(error) = result else {
        panic!("a same-type Ok must fail the dynamic ordinal check")
    };
    assert!(matches!(
        error.fault,
        Fault::WrongEnumVariant {
            expected: 1,
            actual: 0
        }
    ));
    let location = error.location.unwrap();
    assert_eq!(location.function.declaration.name(), Some("branch"));
    let index = observed.unwrap();
    assert_eq!(
        location.body,
        image.revision.code.resolved(index).body.local()
    );
    let body = image.revision.code.body(index).unwrap();
    assert_eq!(
        body.instruction(location.pc).opcode(),
        Opcode::GetEnumPayloadScalar
    );
}

#[test]
fn failed_err_allocation_and_mark_preserve_live_results_until_the_next_gc() {
    let cancel = CancellationToken::default();
    let image = fixture(RESULT, &cancel);
    // The VM keeps both arms in two words. The host needs a rooted Result.
    let origin = entry(&image, "wide_origin");
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let kept = rooted(vm.run(origin, &[], &cancel).unwrap());
    let kept_bytes = vm.heap.live_bytes();
    drop(vm.run(origin, &[], &cancel).unwrap());
    let before_failure = vm.heap.live_bytes();
    assert!(before_failure > kept_bytes);

    vm.heap.fail_object_allocation = true;
    let Err(error) = vm.run(origin, &[], &cancel) else {
        panic!("expected host boundary allocation failure")
    };
    assert!(matches!(
        error.fault,
        Fault::Heap(GcError::AllocationFailure)
    ));
    let location = error.location.unwrap();
    let index = image.revision.body_index(origin).unwrap();
    assert_eq!(
        location.body,
        image.revision.code.resolved(index).body.local()
    );
    let body = image.revision.code.body(index).unwrap();
    assert_eq!(body.instruction(location.pc).opcode(), Opcode::ReturnRef);
    assert_idle(vm.dedicated.as_deref().unwrap());
    assert_eq!(vm.heap.live_bytes(), before_failure);

    let kept_slot = vm.heap.root_slot(&kept.root).unwrap();
    // SAFETY: the kept lease is still live; the carrier is supplied as a root.
    let carrier = unsafe { vm.heap.alloc(0, &[kept_slot], &[]) }.unwrap();
    let before_mark = vm.heap.live_bytes();
    vm.heap.fail_mark_growth = true;
    // SAFETY: no VM stack is active; the carrier is freshly allocated here.
    assert_eq!(
        unsafe { vm.heap.collect(&[carrier]) },
        Err(GcError::AllocationFailure)
    );
    assert_eq!(vm.heap.live_bytes(), before_mark);
    // SAFETY: the VM is idle; only the kept Result has an external lease.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), kept_bytes);
    assert_payload(&vm.heap, &kept, 1, 42);
    drop(kept);
    // SAFETY: no live roots remain.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), 0);
}
