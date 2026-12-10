use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{BindError, CompactProviders, DriveStatus, Limits, Program, Runtime};
use kagari_source::source::SourceFile;

use crate::compact_fixture::{compile_fixture, stripped_product};

const URI: &str = "compact-kernel-async-budget.kgr";
const SOURCE: &str = include_str!("../fixtures/compact-kernel-async-budget.kgr");

#[test]
fn queued_resume_keeps_its_body_but_calls_and_submissions_see_publication() {
    let cancel = CancellationToken::default();
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], &cancel);
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let link = || -> Program {
        engine
            .link(stripped_product(draft.clone(), &cancel), &cancel)
            .unwrap()
    };
    let program = link();
    assert!(matches!(
        program.bind::<(i32, i32), i32>("bounded"),
        Err(BindError::Signature)
    ));
    assert!(matches!(
        program.bind_async::<(i32, i32), u32>("bounded"),
        Err(BindError::Signature)
    ));
    let task_entry = program.bind_async::<(i32, i32), i32>("bounded").unwrap();
    let wide = program.bind::<(i32,), i32>("wide_caller").unwrap();
    let mut frozen = program.runtime(Limits::default());
    let shared = program.into_shared();
    let mut first = shared.runtime(Limits::default());
    let mut sibling = shared.runtime(Limits::default());
    let queued = first.submit(task_entry, (2, 6), &cancel).unwrap();
    assert!(queued.outcome().is_none());
    assert_eq!(first.drive_bounded(0).unwrap(), DriveStatus::Runnable);

    let different_lineage = link().into_shared();
    let foreign = different_lineage
        .prepare_update(draft.clone(), &cancel)
        .unwrap();
    assert_eq!(
        shared.publish(foreign).unwrap_err().code(),
        "KG_RUNTIME_STALE_HANDLE"
    );
    let stale = shared.prepare_update(draft, &cancel).unwrap();

    let next = SOURCE
        .replace("tail_add(3, subtotal) + 2", "tail_add(3, subtotal) + 20")
        .replace(
            "subchain(start, limit) + 1000",
            "subchain(start, limit) + 2000",
        )
        .replace("seed + 1", "seed + 10");
    let next = compile_fixture(SourceFile::new(URI, next), None, &[], &cancel);
    let update = shared.prepare_update(next, &cancel).unwrap();
    shared.publish(update).unwrap();
    assert_eq!(
        shared.publish(stale).unwrap_err().code(),
        "KG_RUNTIME_STALE_HANDLE"
    );
    let current_entry = shared.bind_async::<(i32, i32), i32>("bounded").unwrap();
    let new = sibling.submit(task_entry, (2, 6), &cancel).unwrap();
    let cancelled = sibling.submit(current_entry, (2, 6), &cancel).unwrap();
    cancelled.cancel();
    assert_eq!(sibling.drive_bounded(256).unwrap(), DriveStatus::Idle);
    assert_eq!(new.outcome().unwrap().result().unwrap(), 2046);
    assert_eq!(
        cancelled.outcome().unwrap().result().unwrap_err().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert_eq!(first.drive_bounded(256).unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 1046);

    assert_eq!(frozen.call(wide, (2,), &cancel).unwrap(), 38);
    assert_eq!(sibling.call(wide, (2,), &cancel).unwrap(), 47);
    let current_wide = shared.bind::<(i32,), i32>("wide_caller").unwrap();
    let mut small: Runtime = shared.runtime(Limits {
        frames: 1,
        ..Limits::default()
    });
    assert_eq!(
        small.call(current_wide, (2,), &cancel).unwrap_err().code(),
        "KG_RUNTIME_STACK_OVERFLOW"
    );
}
