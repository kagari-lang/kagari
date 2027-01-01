use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Authority, Patch},
    program::{ModuleRef, contract::Row},
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{admission::CheckedCompilation, program::lower_changes},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{
    BindError, CompactProviders, DriveStatus, Program, Runtime, RuntimeLimits, SharedProgram,
    Update,
};
use kagari_source::source::SourceFile;

use crate::compact_fixture::{compile_fixture, fixture_view, foundation, stripped_product};

// The checked producer can specialize installed Buffer operations. It does
// not authorize new tables or lexical access for these fixtures.
struct Producer<'a>(&'a CheckedCompilation<'a>, &'a [Vec<ModuleRef>]);

impl Authority for Producer<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.0.module(owner).is_some()
    }

    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        self.1
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

pub(super) fn change(
    program: &SharedProgram,
    before: SourceFile,
    after: SourceFile,
    cancel: &CancellationToken,
    inspect: impl FnOnce(&Patch),
) -> Update {
    let base = program.patch_base();
    let directory = base.directory().unwrap();
    let root = before.id();
    let previous = fixture_view(before, |m| foundation(m, &[]), cancel)
        .check_program(root, cancel)
        .unwrap();
    let baseline = CheckedCompilation::from_program(&previous, cancel)
        .unwrap()
        .baseline(cancel)
        .unwrap();
    let root = after.id();
    let (checked, changes) = fixture_view(after, |m| foundation(m, &[]), cancel)
        .check_update(root, &previous, cancel)
        .unwrap();
    let input = CheckedCompilation::for_changes(&checked, &baseline, &changes, cancel).unwrap();
    let options = Default::default();
    let mir = lower_changes(&input, &options, directory, &changes).unwrap();
    let emitted = emit_patch(&mir, directory, options.optimization.level, cancel).unwrap();
    inspect(&emitted.patch);
    base.prepare(
        emitted.patch,
        &Producer(&input, &emitted.dependencies),
        cancel,
    )
    .unwrap()
}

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

    let next = SOURCE
        .replace("tail_add(3, subtotal) + 2", "tail_add(3, subtotal) + 20")
        .replace(
            "subchain(start, limit) + 1000",
            "subchain(start, limit) + 2000",
        )
        .replace("seed + 1", "seed + 10");
    let prepare = |program: &SharedProgram| {
        change(
            program,
            SourceFile::new(URI, SOURCE),
            SourceFile::new(URI, &next),
            &cancel,
            |_| {},
        )
    };
    let foreign = prepare(&link().into_shared());
    assert_eq!(
        shared.publish(foreign).unwrap_err().code(),
        "KG_RUNTIME_STALE_HANDLE"
    );
    let stale = prepare(&shared);

    // One 24-byte Compact frame and this scalar-only caller's entire outgoing area.
    let caller = draft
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
        small.root_string_with_cancel("limited", &cancel),
        Err(error) if error.code() == "KG_RUNTIME_RESOURCE_LIMIT_EXCEEDED"
    ));
    let update = prepare(&shared);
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
        small.root_string_with_cancel("limited", &cancel),
        Err(error) if error.code() == "KG_RUNTIME_RESOURCE_LIMIT_EXCEEDED"
    ));
}
