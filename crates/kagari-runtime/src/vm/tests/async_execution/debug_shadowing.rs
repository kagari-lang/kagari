use super::{assert_scalar_outcome, compile, link, run_root};
use crate::vm::{
    Argument, Limits, Value, Vm,
    driver::{DriveStatus, TaskHandle},
};
use kagari_base::cancellation::CancellationToken;
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};

const SOURCE: &str =
    include_str!("../../../../tests/fixtures/compact-kernel-async-debug-shadowing.kgr");

#[test]
fn compact_debugger_restores_a_shadowed_watch_only_reference_across_await() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(
            "compact-kernel-async-debug-shadowing.kgr",
            SOURCE,
            level,
            &cancel,
        );
        let (program, [delayed]) = link(product, ["delayed"], &cancel);
        let mut vm = Vm::dedicated(program.image, Limits::default());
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
        assert_watched(&mut vm, &task, 22);

        assert!(finish_first.complete(Value::Scalar(3)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        // SAFETY: the second await has parked the chain again.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_watched(&mut vm, &task, 11);

        assert!(finish_second.complete(Value::Scalar(4)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert_scalar_outcome(&task, 7);
    }
}

fn assert_watched(vm: &mut Vm, task: &TaskHandle, expected: u64) {
    let root = vm
        .watch_parked(task, 0, "watched")
        .unwrap()
        .root()
        .expect("expected the lexical binding holding [{expected}]")
        .root()
        .clone();
    let slot = vm.heap.root_slot(&root).unwrap();
    // SAFETY: the independent watch root is live and the fixture binds arrays of i32.
    unsafe {
        assert_eq!(vm.heap.array_len(slot), Ok(1));
        assert_eq!(vm.heap.array_scalar(slot, 0), Ok(expected));
    }
}
