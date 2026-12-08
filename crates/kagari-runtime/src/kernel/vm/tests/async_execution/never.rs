use super::{assert_scalar_outcome, compile, function, link, run_root};
use crate::kernel::vm::{Argument, ExecutionError, Fault, Limits, Value, Vm, driver::DriveStatus};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    verify::VerifiedCompactProgram,
    word::{
        Opcode, Operands, ResultSlot,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::{
    exec_types::{ConcreteFunctionIdentity, GeneratedEntry},
    ids::FunctionRef,
};
use kagari_mir::passes::OptLevel;
use kagari_types::{
    arithmetic::ArithmeticError,
    scalar::{BuiltinType, error::ScalarError},
    ty::Ty,
};
use rstest::rstest;

const URI: &str = "compact-kernel-indirect-never.kgr";
const SOURCE: &str =
    include_str!("../../../../../tests/fixtures/compact-kernel-indirect-never.kgr");

#[rstest]
#[case(OptLevel::None)]
#[case(OptLevel::Release)]
fn indirect_never_calls_preserve_the_original_trap(#[case] level: OptLevel) {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, level, &cancel);
    let (via_closure, _) = function(&product, "via_closure");
    let (invoke, _) = function(&product, "invoke");
    let closure = product
        .instructions(via_closure)
        .unwrap()
        .iter()
        .find_map(|op| match op.operands {
            Operands::MakeClosure { target, .. } => Some(FunctionRef::new(target as usize)),
            _ => None,
        })
        .unwrap();
    let (method, _) = function(&product, "halt");
    let targets = [closure, method].map(|body| trap_site(&product, body));
    assert_guard(&product, via_closure, Opcode::CallClosure);
    assert_guard(&product, invoke, Opcode::CallInterface);
    let (image, [closure, interface, marker]) = link(
        product,
        ["via_closure", "via_interface", "get_marker"],
        &cancel,
    );
    let mut vm = Vm::dedicated(image.image, Limits::default());
    for ((entry, mark), site) in [(closure, 11), (interface, 22)].into_iter().zip(targets) {
        let Err(error) = vm.run_named(
            &entry,
            &[Argument::Scalar(mark), Argument::Scalar(0)],
            &cancel,
        ) else {
            panic!("Never call completed normally");
        };
        assert_divide(&error, &site);
        assert!(
            matches!(vm.run_named(&marker, &[], &cancel), Ok(Value::Scalar(bits)) if bits == mark)
        );
    }
}

#[test]
fn never_await_preserves_the_producer_trap_across_parking() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::Release, &cancel);
    let resume = |name| {
        let (_, identity) = function(&product, name);
        let index = product.program().functions.iter().position(|body| {
            matches!(body.identity.generated.as_deref(), Some(GeneratedEntry::AsyncResume { factory }) if **factory == identity)
        }).unwrap();
        FunctionRef::new(index)
    };
    let site = trap_site(&product, resume("stop_after"));
    assert_guard(&product, resume("await_future"), Opcode::Await);
    assert_guard(&product, resume("await_task"), Opcode::Await);
    let (image, [produce, await_future, await_task, marker]) = link(
        product,
        ["stop_after", "await_future", "await_task", "get_marker"],
        &cancel,
    );
    let mut vm = Vm::dedicated(image.image, Limits::default());
    let pending = |vm: &mut Vm| vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let (gate, unused) = pending(&mut vm);
    let cold = run_root(
        &mut vm,
        &await_future,
        &[Argument::Ref(&gate), Argument::Scalar(0)],
        &cancel,
    );
    let normal = vm.start_task(&cold).unwrap();
    assert_eq!(vm.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_scalar_outcome(&normal, 42);
    drop(unused);

    for shared in [false, true] {
        let scope = vm.open_task_scope();
        let (gate, completion) = pending(&mut vm);
        let cold = if shared {
            let producer = run_root(&mut vm, &produce, &[Argument::Ref(&gate)], &cancel);
            let task = vm.start_script_task(&scope, &producer).unwrap();
            run_root(&mut vm, &await_task, &[Argument::Ref(&task)], &cancel)
        } else {
            run_root(
                &mut vm,
                &await_future,
                &[Argument::Ref(&gate), Argument::Scalar(1)],
                &cancel,
            )
        };
        let waiting = vm.start_task(&cold).unwrap();
        assert_eq!(vm.drive_bounded(128).unwrap(), DriveStatus::Waiting);
        assert!(waiting.outcome().is_none());
        assert!(matches!(
            vm.run_named(&marker, &[], &cancel),
            Ok(Value::Scalar(31))
        ));
        assert!(completion.complete(Value::Scalar(0)).unwrap());
        assert_eq!(vm.drive_bounded(128).unwrap(), DriveStatus::Idle);
        let outcome = waiting.outcome().unwrap();
        let Err(error) = outcome.as_ref() else {
            panic!("Never await completed normally");
        };
        if shared {
            let Fault::TaskDependency(producer) = &error.fault else {
                panic!("expected original Task failure, got {error:?}");
            };
            assert_divide(&producer.original, &site);
            let location = error.location.as_ref().unwrap();
            assert_eq!((location.function.as_ref(), location.pc), (&site.0, site.1));
        } else {
            assert_divide(error, &site);
        }
        assert!(matches!(
            vm.run_named(&marker, &[], &cancel),
            Ok(Value::Scalar(32))
        ));
    }
}

fn assert_guard(product: &VerifiedCompactProgram, body: FunctionRef, opcode: Opcode) {
    let code = product.instructions(body).unwrap();
    let index = code.iter().position(|op| op.opcode == opcode).unwrap();
    let (call, trap) = (code[index], code[index + 1]);
    assert!(matches!(
        call.operands,
        Operands::CallClosure {
            result: ResultSlot::Unit,
            ..
        } | Operands::CallInterface {
            result: ResultSlot::Unit,
            ..
        } | Operands::Await {
            result: ResultSlot::Unit,
            ..
        }
    ));
    assert_eq!((trap.opcode, trap.start_pc), (Opcode::Trap, call.next_pc));
}

fn trap_site(
    product: &VerifiedCompactProgram,
    body: FunctionRef,
) -> (ConcreteFunctionIdentity, usize) {
    let function = product.function(body).unwrap();
    assert!(function.signature.result.is_never());
    let pc = product
        .instructions(body)
        .unwrap()
        .iter()
        .find_map(|op| {
            matches!(
                op.operands,
                Operands::Numeric {
                    op: NumericOp::Binary {
                        op: NumericBinaryOp::Div,
                        ..
                    },
                    ..
                }
            )
            .then_some(op.start_pc)
        })
        .unwrap();
    (function.identity.clone(), pc)
}

fn assert_divide(error: &ExecutionError, (body, pc): &(ConcreteFunctionIdentity, usize)) {
    assert!(
        matches!(
            error.fault,
            Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))
        ),
        "{error:?}"
    );
    let location = error.location.as_ref().unwrap();
    assert_eq!((location.function.as_ref(), location.pc), (body, *pc));
}
