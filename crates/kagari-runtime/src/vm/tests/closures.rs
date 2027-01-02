use crate::code::tests::patch;
#[cfg(all(target_pointer_width = "64", target_endian = "little"))]
mod ownership;

use crate::vm::FaultOrigin;
use std::{ptr, sync::Arc};

use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, exec_types::ConcreteFunctionIdentity};

use crate::code::{BodyIndex, NamedEntry};

use super::{
    Argument, CallFrame, CancellationToken, Execution, Fault, FunctionRef, GcHeap, Opcode,
    Operands, Published, RuntimeLimits, Scratch, SharedProgram, TypedRoot, Value,
    VerifiedCompactProgram, Vm, assert_idle, compile_as, function,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-closures.kgr");
const URI: &str = "compact-kernel-closures.kgr";

fn identity(program: &VerifiedCompactProgram, name: &str) -> ConcreteFunctionIdentity {
    function(program, name).1
}

fn rooted(value: Value) -> TypedRoot {
    let Value::Ref(value) = value else {
        panic!("expected callable reference")
    };
    value
}

fn invoke(vm: &mut Vm, entry: &NamedEntry, callable: &TypedRoot, delta: u64, expected: u64) {
    assert!(
        matches!(vm.run_named(entry, &[Argument::Ref(callable), Argument::Scalar(delta)], &CancellationToken::default()).unwrap(), Value::Scalar(value) if value == expected)
    );
}

#[test]
fn removed_generated_body_remains_live_through_its_closure_but_named_values_use_current_slots() {
    let cancel = CancellationToken::default();
    let program = compile_as(URI, SOURCE);
    let [(maker, make_id), (named_maker, named_id)] =
        ["make", "make_named"].map(|name| function(&program, name));
    let [target, named_target] = [maker, named_maker].map(|maker| {
        program
            .instructions(maker)
            .unwrap()
            .iter()
            .find_map(|op| match op.operands {
                Operands::MakeClosure { target, .. } => Some(BodyIndex::new(target)),
                _ => None,
            })
            .unwrap()
    });
    let retained = program
        .function(FunctionRef::new(target.index() as usize))
        .unwrap()
        .identity
        .clone();
    let invoke_id = identity(&program, "invoke");
    let helper = identity(&program, "helper");
    let named_identity = program
        .function(FunctionRef::new(named_target.index() as usize))
        .unwrap()
        .identity
        .clone();
    let before = Published::link(program, &cancel).unwrap();
    let factory = before
        .revision
        .body_index(before.function_ref(&make_id).unwrap())
        .unwrap();
    let selected = before.revision.code.resolved(factory).child(target);
    let recycled = selected.body.function().active_index();
    assert!(before.revision.code.native_target(recycled).is_none());
    assert_eq!(selected.body.function().closure_tag(), 0);
    assert!(ptr::eq(
        before.revision.code.body(recycled).unwrap(),
        selected.body.function()
    ));
    drop(selected);
    let old = Arc::downgrade(
        &before
            .revision
            .code
            .resolved(factory)
            .child(target)
            .body
            .unit,
    );
    let named_target = before
        .revision
        .body_index(before.function_ref(&named_identity).unwrap())
        .unwrap();
    let old_named = Arc::downgrade(before.revision.code.select(named_target));
    let helper_body = before
        .revision
        .body_index(before.function_ref(&helper).unwrap())
        .unwrap();
    let old_helper = Arc::downgrade(before.revision.code.select(helper_body));
    assert_eq!(before.function_ref(&retained), None);
    let named_slots = before.revision.named_slot_count();
    let [make, make_named, call] =
        [make_id, named_id, invoke_id].map(|id| before.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(before.clone()));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let generated = rooted(
        vm.run_named(&make, &[Argument::Scalar(10), Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let named = rooted(vm.run_named(&make_named, &[], &cancel).unwrap());
    invoke(&mut vm, &call, &generated, 1, 24);
    invoke(&mut vm, &call, &generated, 1, 25);
    invoke(&mut vm, &call, &named, 4, 104);
    invoke(&mut vm, &call, &generated, 0, 25);

    let (prefix, factory) = SOURCE.split_once("pub fn make(").unwrap();
    let (_, rest) = factory.split_once("pub fn make_named").unwrap();
    let prefix = prefix.replace("value + 10", "value + 20");
    // Supply a new generated site unrelated to the retired factory. The
    // next batch must reuse even the hole left by its lexical child.
    let rest = rest.replace("value + 100", "value + 200").replace(
        "callable(delta)",
        "val forward = |x: i32| { callable(x) }; forward(delta)",
    );
    // The next maker returns a named value instead; its old generated body is absent.
    let without_helper = format!(
        "pub fn make(initial: i32, bias: i32) -> fn(i32) -> i32 {{ make_named() }}\n\npub fn make_named{rest}"
    );
    let replacement = prefix + &without_helper;
    let current = patch::edit(&before, URI, SOURCE, &replacement, &cancel);
    assert_eq!(current.next.function_ref(&retained), None);
    let reused = current.next.revision.code.resolved(recycled);
    assert!(!Arc::ptr_eq(&reused.body.unit, &old.upgrade().unwrap()));
    assert!(current.next.revision.code.native_target(recycled).is_none());
    assert_eq!(current.next.revision.named_slot_count(), named_slots);
    let descriptors = Arc::downgrade(&before.revision.code.descriptors);
    let view = Arc::downgrade(&before.revision);
    let reload = before.reload_watch();
    shared.publish(current).unwrap();
    drop(before);

    invoke(&mut vm, &call, &generated, 5, 40); // 17 (old cell) + 20 (current helper) + 3 (old bias)
    invoke(&mut vm, &call, &named, 4, 204);
    // Outer entry has no caller's closure site. The recycled index must not
    // replace the generated body, and the named value must not pin old code.
    for (callback, expected) in [(&generated, 40), (&named, 200)] {
        let value = vm
            .run_callback(callback, &[Argument::Scalar(0)], &cancel)
            .unwrap();
        assert!(matches!(value, Value::Scalar(bits) if bits == expected));
    }
    assert!(old.upgrade().is_some());
    assert!(old_helper.upgrade().is_none());
    assert!(
        old_named.upgrade().is_none(),
        "a named value retains only its slot"
    );
    assert!(
        descriptors.upgrade().is_some(),
        "the exact selection keeps its execution layouts"
    );
    assert!(view.upgrade().is_none());
    assert!(reload.upgrade().is_none());
    // Reintroducing and removing the same creation site must not leave
    // holes or consume additional lineage dispatch indices.
    let final_source = replacement.replacen("value + 20", "value + 30", 1);
    let mut retired = Vec::new();
    let mut previous = replacement.as_str();
    for source in [SOURCE, &replacement, SOURCE, &final_source] {
        retired.push(Arc::downgrade(&shared.snapshot()));
        let next = patch::edit(&shared.committed(), URI, previous, source, &cancel);
        previous = source;
        assert_eq!(next.next.revision.named_slot_count(), named_slots);
        shared.publish(next).unwrap();
    }
    // The lagging actor owns only its adopted code, even after skipped updates.
    assert!(retired[0].upgrade().is_some());
    assert!(retired[1..].iter().all(|lease| lease.upgrade().is_none()));
    invoke(&mut vm, &call, &named, 5, 205);
    assert!(retired[0].upgrade().is_none());
    invoke(&mut vm, &call, &generated, 1, 51); // 18 + 30 + 3
    assert!(old.upgrade().is_some());
    // Keep a lagging actor, a stable binding and only the retired descriptors
    // for each replaced helper. None of them owns the intervening code.
    let idle = Vm::actor(shared.clone(), RuntimeLimits::default());
    let binding = shared.committed().bind_named(&helper).unwrap();
    let mut metadata = Vec::new();
    let mut units = Vec::new();
    let mut previous = final_source.clone();
    for generation in 1..=128 {
        let current = shared.snapshot();
        let slot = current.resolve_named(&binding).unwrap();
        let index = current.body_index(slot).unwrap();
        units.push(Arc::downgrade(current.code.select(index)));
        metadata.push((current.image_id(), Arc::clone(&current.code.descriptors)));
        drop(current);
        let source =
            final_source.replacen("value + 30", &format!("value + {}", 30 + generation), 1);
        let next = patch::edit(&shared.committed(), URI, &previous, &source, &cancel);
        shared.publish(next).unwrap();
        previous = source;
        if matches!(generation, 1 | 16 | 128) {
            assert!(
                matches!(vm.run_named(&binding,&[Argument::Scalar(1)],&cancel).unwrap(),Value::Scalar(v) if v==31+generation)
            );
            assert!(units[0].upgrade().is_some());
            assert!(units[1..].iter().all(|unit| unit.upgrade().is_none()));
            assert!(
                metadata
                    .iter()
                    .all(|(id, descriptors)| descriptors.image_id() == *id)
            );
            assert!(old.upgrade().is_some());
            invoke(&mut vm, &call, &generated, 0, 51 + generation);
        }
    }
    drop(idle);
    assert!(units.iter().all(|unit| unit.upgrade().is_none()));
    drop(generated);
    // SAFETY: the VM is idle and the named callable is externally rooted.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(
        old.upgrade().is_none(),
        "the named value must not keep the old generated unit alive"
    );
}

#[test]
fn mutable_reference_capture_and_reference_user_argument_survive_pre_call_collection() {
    let cancel = CancellationToken::default();
    let product = compile_as(URI, SOURCE);
    let run = identity(&product, "ref_run");
    let image = Published::link(product, &cancel).unwrap();
    let function = image.function_ref(&run).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let mut count = 0;
    let mut collect = |heap: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        assert_eq!(frame.image, 0);
        assert!(
            scratch.images.is_empty(),
            "same-image captures borrow active bodies"
        );
        if op == Opcode::CallClosure {
            count += 1;
            // SAFETY: the observer runs at an instruction boundary. The
            // capture, ordinary argument and staged pair all own roots.
            unsafe { heap.collect(&scratch.refs) }.unwrap();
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
        before_instruction: Some(&mut collect),
    }
    .run(function, &[])
    .unwrap();
    assert_eq!(count, 2);
    assert!(matches!(result, Value::Scalar(78)));
    assert_idle(&scratch);
}

#[test]
fn closure_call_cancellation_and_reservation_failure_leave_staging_unmodified() {
    let product = compile_as(URI, SOURCE);
    let [make, call] = ["make", "invoke"].map(|name| identity(&product, name));
    let image = Published::link(product, &CancellationToken::default()).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let make = image.bind_named(&make).unwrap();
    let call_slot = image.function_ref(&call).unwrap();
    let call = image.bind_named(&call).unwrap();
    let callable = rooted(
        vm.run_named(
            &make,
            &[Argument::Scalar(10), Argument::Scalar(3)],
            &CancellationToken::default(),
        )
        .unwrap(),
    );
    let args = [Argument::Ref(&callable), Argument::Scalar(2)];
    for cancelled in [false, true] {
        let cancel = CancellationToken::default();
        let mut before = None;
        let mut interrupt = |_: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
            if op == Opcode::CallClosure {
                assert!(
                    before
                        .replace((frame, scratch.refs.clone(), scratch.scalars.to_vec()))
                        .is_none()
                );
                if cancelled {
                    cancel.cancel();
                } else {
                    scratch.fail_frame_growth = true;
                }
            }
        };
        let mut scratch = Scratch::default();
        let mut execution = Execution {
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
            before_instruction: Some(&mut interrupt),
        };
        execution.enter(call_slot, &args).unwrap();
        let result = execution.run_loop(&mut FaultOrigin::Instruction);
        if cancelled && !EXECUTION_CANCELLATION {
            assert!(matches!(result, Ok(Value::Scalar(25))));
            assert!(cancel.check().is_err());
            drop(execution);
            assert!(before.is_some());
            assert_idle(&scratch);
            continue;
        }
        let Err(error) = result else {
            panic!("dynamic call must not enter")
        };
        assert!(matches!(
            (cancelled, error),
            (false, Fault::AllocationFailure) | (true, Fault::Cancelled)
        ));
        let scratch = &execution.scratch;
        assert_eq!(scratch.frames.len(), 1);
        assert!(scratch.images.is_empty());
        let after = (
            scratch.frames[0],
            scratch.refs.clone(),
            scratch.scalars.to_vec(),
        );
        drop(execution);
        assert_eq!(before.unwrap(), after);
    }
    // Without automatic cancellation the interrupted call committed its
    // delta. A rejected call must leave the captured total at its initial value.
    let expected = if EXECUTION_CANCELLATION { 25 } else { 27 };
    invoke(&mut vm, &call, &callable, 2, expected);
}
