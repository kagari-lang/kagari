use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{
    BindError, CompactProviders, DriveStatus, Program, Runtime, RuntimeLimits,
};
use kagari_source::source::SourceFile;

use crate::compact_fixture::{compile_fixture, stripped_product};

const URI: &str = "compact-kernel-async-control.kgr";
const SOURCE: &str = include_str!("../fixtures/compact-kernel-async-control.kgr");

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
    let mut frozen = program.runtime(RuntimeLimits::default());
    let shared = program.into_shared();
    let mut first = shared.runtime(RuntimeLimits::default());
    let mut sibling = shared.runtime(RuntimeLimits::default());
    let queued = first
        .submit_with_cancel(task_entry, (2, 6), &cancel)
        .unwrap();
    assert!(queued.outcome().is_none());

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
    // One 24-byte Compact frame and this scalar-only caller's entire outgoing area.
    let caller = next
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("wide_caller"))
        .unwrap();
    let caller_bytes =
        24 + (caller.scalars.len() + usize::from(caller.max_out_scalars)) * size_of::<u64>();
    let mut small: Runtime = shared.runtime(RuntimeLimits {
        max_stack_bytes: caller_bytes,
        max_heap_bytes: 0,
    });
    assert!(matches!(
        small.root_string("limited", &cancel),
        Err(error) if error.code() == "KG_RUNTIME_RESOURCE_LIMIT_EXCEEDED"
    ));
    let update = shared.prepare_update(next, &cancel).unwrap();
    shared.publish(update).unwrap();
    assert_eq!(
        shared.publish(stale).unwrap_err().code(),
        "KG_RUNTIME_STALE_HANDLE"
    );
    let current_entry = shared.bind_async::<(i32, i32), i32>("bounded").unwrap();
    let new = sibling
        .submit_with_cancel(task_entry, (2, 6), &cancel)
        .unwrap();
    let cancelled = sibling
        .submit_with_cancel(current_entry, (2, 6), &cancel)
        .unwrap();
    cancelled.cancel();
    assert_eq!(sibling.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(new.outcome().unwrap().result().unwrap(), 2046);
    assert_eq!(
        cancelled.outcome().unwrap().result().unwrap_err().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert_eq!(first.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 1046);

    assert_eq!(frozen.call_with_cancel(wide, (2,), &cancel).unwrap(), 38);
    assert_eq!(sibling.call_with_cancel(wide, (2,), &cancel).unwrap(), 47);
    let current_wide = shared.bind::<(i32,), i32>("wide_caller").unwrap();
    small.start_backend_observation();
    let denied = small
        .call_with_cancel(current_wide, (2,), &cancel)
        .unwrap_err();
    assert_eq!(denied.code(), "KG_RUNTIME_STACK_OVERFLOW");
    assert_eq!(
        denied.location().unwrap().function().declaration.name(),
        Some("wide_caller")
    );
    assert_eq!(small.take_backend_observation().unwrap().interpreted, 1);
    assert!(matches!(
        small.root_string("limited", &cancel),
        Err(error) if error.code() == "KG_RUNTIME_RESOURCE_LIMIT_EXCEEDED"
    ));
}
