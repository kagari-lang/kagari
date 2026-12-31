use std::sync::Arc;

use super::{assert_scalar_outcome, compile, link, patch, resume_of, run_root, sources};
use crate::vm::{
    Argument, RuntimeLimits, Value, Vm,
    driver::{DriveStatus, TaskHandle},
    publication::SharedProgram,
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

#[test]
fn range_reloads_while_parked_and_restores_outer_binding_after_max() {
    const URI: &str = "compact-kernel-async-ranges.kgr";
    const LOOPS: &str = include_str!("../../../../tests/fixtures/compact-kernel-async-ranges.kgr");
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Debug, OptLevel::Release] {
        let product = compile(URI, LOOPS, level, &cancel);
        let resume = product.function(resume_of(&product, "traverse")).unwrap();
        for local in &resume.debug.locals {
            assert!(
                matches!(
                    local.name.as_str(),
                    "right" | "first" | "last" | "finish" | "calls" | "item" | "total" | "delta"
                ),
                "unexpected loop local {local:?}"
            );
        }
        let (program, [traverse]) = link(product, ["traverse"], &cancel);
        let original = program.revision.image_id();
        let shared = Arc::new(SharedProgram::new(program));
        let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
        let [(right, end), (first, one), (last, two), (finish, done)] =
            [(); 4].map(|()| vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap());
        let future = run_root(
            &mut vm,
            &traverse,
            &[&right, &first, &last, &finish].map(Argument::Ref),
            &cancel,
        );
        let task = vm.start_task(&future).unwrap();
        drop((right, first, last, finish, future));

        for (site, item, completion, value) in [
            ("right.await", 7, end, i32::MAX as u64),
            ("first.await", i32::MAX - 1, one, 3),
            ("last.await", i32::MAX, two, 4),
            ("finish.await", 7, done, 5),
        ] {
            assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
            if site == "first.await" {
                let replacement = LOOPS
                    .replace("item + 10", "item + 20")
                    .replace("1000 *", "2000 *");
                let next = patch::edit_with(
                    &shared.committed(),
                    URI,
                    LOOPS,
                    &replacement,
                    &cancel,
                    |file| sources(file, &cancel),
                );
                shared.publish(next).unwrap();
                assert_ne!(shared.snapshot().image_id(), original);
            }
            // SAFETY: Scratch is idle. The registered continuation owns the calls array.
            unsafe { vm.heap.collect(&[]) }.unwrap();
            let parked = vm.parked_location(&task, 0).unwrap();
            assert_eq!(parked.image_id, original);
            let span = parked.source.unwrap().span;
            assert_eq!(&LOOPS[span.start as usize..span.end as usize], site);
            assert_eq!(
                vm.watch_parked(&task, 0, "item").unwrap().scalar::<i32>(),
                (level != OptLevel::Release).then_some(item),
                "{level:?} at {site}"
            );
            assert!(completion.complete(Value::Scalar(value)).unwrap());
        }
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        // One left endpoint, both current scores, original resume and restored outer item.
        assert_scalar_outcome(&task, 1000 + 100 + 21 + 3 + 20 + 4 + 5 + 7);
        assert!(vm.parked_location(&task, 0).is_none());
    }
}
