use super::{assert_scalar_outcome, compile, link, run_root};
use crate::vm::{
    Argument, RuntimeLimits, Value, Vm,
    driver::{DriveStatus, TaskHandle},
};
use kagari_base::cancellation::CancellationToken;
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};

const SOURCE: &str =
    include_str!("../../../../tests/fixtures/compact-kernel-async-debug-shadowing.kgr");

#[test]
fn shadowed_watch_only_references_across_await_follow_build_policy() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Debug, OptLevel::Release] {
        let product = compile(
            "compact-kernel-async-debug-shadowing.kgr",
            SOURCE,
            level,
            &cancel,
        );
        let (program, [delayed]) = link(product, ["delayed"], &cancel);
        let mut vm = Vm::dedicated(program.revision, RuntimeLimits::default());
        let [(first, finish_first), (second, finish_second)] =
            [(); 2].map(|()| vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap());
        let future = run_root(
            &mut vm,
            &delayed,
            &[Argument::Ref(&first), Argument::Ref(&second)],
            &cancel,
        );
        let task = vm.start_task(&future).unwrap();
        drop((first, second, future));

        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        // SAFETY: both arrays are debug-only, Scratch is idle, and the parked chain owns its roots.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_watched(&mut vm, &task, level, 22);
        // The outer Future is live for the next await. An unavailable inner
        // scalar must still shadow it, even when it has no physical home.
        let shadow = vm.watch_parked(&task, 0, "second").unwrap();
        if level == OptLevel::Release {
            assert!(shadow.ty().is_none());
        } else {
            assert_eq!(shadow.scalar::<i32>(), Some(42));
        }

        assert!(finish_first.complete(Value::Scalar(3)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        // SAFETY: the second await has parked the chain again.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_watched(&mut vm, &task, level, 11);

        assert!(finish_second.complete(Value::Scalar(4)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert_scalar_outcome(&task, 7);
    }
}

fn assert_watched(vm: &mut Vm, task: &TaskHandle, level: OptLevel, expected: u64) {
    let watch = vm.watch_parked(task, 0, "watched").unwrap();
    if level == OptLevel::Release {
        assert!(watch.ty().is_none());
        return;
    }
    let root = watch
        .root()
        .expect("missing lexical binding")
        .root()
        .clone();
    let slot = vm.heap.root_slot(&root).unwrap();
    // SAFETY: the independent watch root is live and the fixture binds arrays of i32.
    unsafe {
        assert_eq!(vm.heap.array_len(slot), Ok(1));
        assert_eq!(vm.heap.array_scalar(slot, 0), Ok(expected));
    }
}
