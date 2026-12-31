use crate::code::Selection;
use crate::code::tests::patch;
use crate::{compact::jit::BackendCounts, vm::FaultOrigin};

use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;

use super::{
    Argument, CallFrame, CancellationToken, Execution, Fault, GcHeap, Opcode, Published,
    RuntimeLimits, Scratch, Value, Vm, assert_idle, compile_as, entry_bytes, function,
};

const SOURCE: &str = include_str!("../../../../kagari-compiler/tests/fixtures/compact-tail.kgr");
const URI: &str = "compact-tail.kgr";

#[test]
fn scalar_tail_reuse_keeps_argument_snapshots_origin_and_one_frame() {
    let cancel = CancellationToken::default();
    let product = compile_as(URI, SOURCE);
    let (wire, rotate) = function(&product, "rotate");
    assert_eq!(product.self_tail_calls(wire).unwrap().len(), 1);
    let (_, with_ref) = function(&product, "with_ref");
    let (_, returns_ref) = function(&product, "returns_ref");
    let image = Published::link(product, &cancel).unwrap();
    let rotate = image.function_ref(&rotate).unwrap();
    let with_ref = image.function_ref(&with_ref).unwrap();
    let returns_ref = image.function_ref(&returns_ref).unwrap();
    let limits = RuntimeLimits {
        max_stack_bytes: entry_bytes(&image.revision, rotate),
        ..RuntimeLimits::default()
    };
    let mut vm = Vm::dedicated(image.revision.clone(), limits);
    let args = [101, 30, 7].map(Argument::Scalar);
    vm.start_backend_observation();
    assert!(
        matches!(vm.run(rotate, &args, &cancel).unwrap(), Value::Scalar(bits) if bits as i64 == -23)
    );
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 1,
            ..BackendCounts::default()
        })
    );

    let args = [4, i32::MAX as u64, -1_i64 as u64].map(Argument::Scalar);
    let Err(error) = vm.run(rotate, &args, &cancel) else {
        panic!("expected overflow")
    };
    assert!(matches!(error.fault, Fault::Overflow));
    let failed = error.location.unwrap();
    assert!(failed.tail_calls_elided);
    assert_eq!(failed.body, image.revision.body_index(rotate).unwrap());
    let span = failed.source.unwrap().span;
    assert_eq!(
        &SOURCE[span.start as usize..span.end as usize],
        "left - right"
    );

    vm.limits.max_stack_bytes = entry_bytes(&image.revision, returns_ref);
    let Err(error) = vm.run(returns_ref, &[Argument::Scalar(4)], &cancel) else {
        panic!("ref return must not reuse the frame")
    };
    assert!(matches!(error.fault, Fault::StackOverflow));
    assert!(!error.location.unwrap().tail_calls_elided);
    let Value::Ref(label) = vm
        .run(returns_ref, &[Argument::Scalar(0)], &cancel)
        .unwrap()
    else {
        panic!("expected label")
    };
    vm.limits.max_stack_bytes = entry_bytes(&image.revision, with_ref);
    let Err(error) = vm.run(
        with_ref,
        &[Argument::Scalar(1), Argument::Ref(&label)],
        &cancel,
    ) else {
        panic!("ref argument must not reuse the frame")
    };
    assert!(matches!(error.fault, Fault::StackOverflow));
    assert!(!error.location.unwrap().tail_calls_elided);

    // Instruction observation restores the ordinary Call ABI and needs another frame.
    for cancel_call in [false, true] {
        let cancel = CancellationToken::default();
        let mut scratch = Scratch::default();
        let mut call_seen = false;
        let mut observe = |_: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, opcode| {
            if opcode == Opcode::CallDirect {
                assert_eq!(scratch.frames.len(), 1);
                call_seen = true;
                if cancel_call {
                    cancel.cancel();
                }
            }
        };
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
            limits,
            cancel: &cancel,
            host: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: Some(&mut observe),
        }
        .run(rotate, &args);
        let Err(error) = result else {
            panic!("ordinary call must not enter")
        };
        assert!(matches!(
            (cancel_call && EXECUTION_CANCELLATION, error.fault),
            (true, Fault::Cancelled) | (false, Fault::StackOverflow)
        ));
        assert!(call_seen);
        let location = error.location.unwrap();
        assert!(!location.tail_calls_elided);
        let body = image.revision.function(rotate).unwrap();
        assert_eq!(body.instruction(location.pc).opcode(), Opcode::CallDirect);
        assert_idle(&scratch);
    }
}

#[test]
fn a_retained_body_calls_the_current_self_target_without_replacing_itself() {
    let cancel = CancellationToken::default();
    let product = compile_as(URI, SOURCE);
    let (_, rotate) = function(&product, "rotate");
    let old = Published::link(product, &cancel).unwrap();
    let current = patch::edit(
        &old,
        URI,
        SOURCE,
        &SOURCE.replace("left - right", "right - left"),
        &cancel,
    );
    let slot = old.function_ref(&rotate).unwrap();
    let mut vm = Vm::dedicated(current.next.revision.clone(), RuntimeLimits::default());
    let args = [3, 30, 7].map(Argument::Scalar);
    let retained = entry_bytes(&old.revision, slot) + size_of::<Selection>();
    let old_body = old.revision.function(slot).unwrap();
    let new_body = current.next.revision.function(slot).unwrap();
    let extra_words = (old_body.local_scalars + new_body.bank_extents[1])
        .saturating_sub(old_body.bank_extents[1]);
    let both = retained + size_of::<CallFrame>() + extra_words * size_of::<u64>();
    for bytes in [retained, both] {
        let mut scratch = Scratch::default();
        let mut execution = Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &current.next.revision,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: RuntimeLimits {
                max_stack_bytes: bytes,
                ..RuntimeLimits::default()
            },
            cancel: &cancel,
            host: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: None,
        };
        execution
            .enter_body(
                old.revision.body_index(slot).unwrap(),
                None,
                Some(
                    old.revision
                        .code
                        .resolved(old.revision.body_index(slot).unwrap())
                        .capture(),
                ),
                None,
                &args,
            )
            .unwrap();
        let result = execution.run_loop(&mut FaultOrigin::Instruction);
        if bytes == retained {
            assert!(matches!(result, Err(Fault::StackOverflow)));
            let location = execution.location(FaultOrigin::Instruction).unwrap();
            assert_eq!(location.image_id, old.revision.image_id());
            assert!(!location.tail_calls_elided);
        } else {
            assert!(
                matches!(result, Ok(Value::Scalar(23))),
                "the current body must reuse its own frame and return through the old caller"
            );
        }
        drop(execution);
        assert_idle(&scratch);
    }
}
