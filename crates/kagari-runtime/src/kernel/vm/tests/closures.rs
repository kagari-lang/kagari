use std::sync::Arc;

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use crate::kernel::code::{LinkError, NamedEntry};

use super::{
    Argument, CallFrame, CancellationToken, Execution, Fault, FunctionRef, GcHeap, Limits, Opcode,
    Operands, ProgramImage, Scratch, SharedProgram, TypedRoot, Value, VerifiedCompactProgram, Vm,
    assert_idle, compile_as, compile_draft,
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-closures.kgr");
const URI: &str = "compact-kernel-closures.kgr";

fn identity(program: &VerifiedCompactProgram, name: &str) -> ConcreteFunctionIdentity {
    program
        .program()
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some(name))
        .unwrap()
        .identity
        .clone()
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
    let functions = ["make", "make_named", "invoke", "helper"].map(|name| identity(&program, name));
    let maker = program
        .program()
        .functions
        .iter()
        .position(|body| body.identity == functions[0])
        .unwrap();
    let generated = program
        .instructions(FunctionRef::new(maker))
        .unwrap()
        .iter()
        .find_map(|op| {
            if let Operands::MakeClosure { target, .. } = op.operands {
                Some(FunctionRef::new(target as usize))
            } else {
                None
            }
        })
        .unwrap();
    let retained = program.function(generated).unwrap().identity.clone();
    let before = ProgramImage::link(program, &cancel).unwrap();
    let retained_slot = before.function_ref(&retained).unwrap();
    let helper_slot = before.function_ref(&functions[3]).unwrap();
    let [make, make_named, call, _] = functions.map(|id| before.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(before.clone()));
    let mut vm = Vm::actor(shared.clone(), Limits::default());
    let generated = rooted(
        vm.run_named(&make, &[Argument::Scalar(10), Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let named = rooted(vm.run_named(&make_named, &[], &cancel).unwrap());
    invoke(&mut vm, &call, &generated, 2, 25);

    let (prefix, factory) = SOURCE.split_once("pub fn make(").unwrap();
    let (_, rest) = factory.split_once("pub fn make_named").unwrap();
    let prefix = prefix.replace("value + 10", "value + 20");
    let rest = rest.replace("value + 100", "value + 200");
    // The next maker returns a named value instead; its old generated body is absent.
    let without_helper = format!(
        "pub fn make(initial: i32, bias: i32) -> fn(i32) -> i32 {{ make_named() }}\n\npub fn make_named{rest}"
    );
    assert!(
        matches!(shared.prepare(&cancel, |_| Ok(compile_draft(URI, &without_helper, &cancel))),
        Err(LinkError::MissingFunction { slot }) if slot == helper_slot)
    );
    let current = shared
        .prepare(&cancel, |_| {
            Ok(compile_draft(URI, &(prefix + &without_helper), &cancel))
        })
        .unwrap();
    assert!(current.function(retained_slot).is_none());
    assert_eq!(current.function_ref(&retained), None);
    let old = Arc::downgrade(&before);
    shared.publish(current).unwrap();
    drop(before);

    invoke(&mut vm, &call, &generated, 5, 40); // 17 (old cell) + 20 (current helper) + 3 (old bias)
    invoke(&mut vm, &call, &named, 4, 204);
    assert!(old.upgrade().is_some());
    drop(generated);
    // SAFETY: the VM is idle and the named callable is externally rooted.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(
        old.upgrade().is_none(),
        "the named value must not keep the old image alive"
    );
    invoke(&mut vm, &call, &named, 5, 205);
}

#[test]
fn mutable_reference_capture_and_reference_user_argument_survive_pre_call_collection() {
    let cancel = CancellationToken::default();
    let product = compile_as(URI, SOURCE);
    let run = identity(&product, "ref_run");
    let image = ProgramImage::link(product, &cancel).unwrap();
    let function = image.function_ref(&run).unwrap();
    let mut vm = Vm::dedicated(image.clone(), Limits::default());
    let mut count = 0;
    let mut collect = |heap: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, op| {
        if op == Opcode::CallClosure {
            count += 1;
            // SAFETY: the observer runs at an instruction boundary. Both the
            // callable with its capture graph and the staged arg are rooted.
            unsafe { heap.collect(&scratch.refs) }.unwrap();
        }
    };
    let mut scratch = Scratch::default();
    let result = Execution {
        image: &image,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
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
    let image = ProgramImage::link(product, &CancellationToken::default()).unwrap();
    let mut vm = Vm::dedicated(image.clone(), Limits::default());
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
                        .replace((frame, scratch.refs.clone(), scratch.scalars.clone()))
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
            image: &image,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            before_instruction: Some(&mut interrupt),
        };
        execution.enter(call_slot, &args).unwrap();
        let Err(error) = execution.run_loop() else {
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
            scratch.scalars.clone(),
        );
        drop(execution);
        assert_eq!(before.unwrap(), after);
    }
    invoke(&mut vm, &call, &callable, 2, 25);
}
