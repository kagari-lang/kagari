use crate::{
    Runtime,
    error::{RuntimeError, RuntimeErrorKind, fault::EngineFault, reason::ErrorReason},
    execution::reentry::reenter,
    host::{
        HostBorrowKind, HostCallContext, HostError, HostObjectId, HostRootHandle,
        fields::{BoundHostField, HostFieldBinding, PreparedHostFieldWrite},
    },
    module::{ExecutableModule, entry::ProgramEntry},
    native::conversion::arguments::ArgumentValues,
    test_support::{authored, bytecode::load_bytecode, layouts},
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    declarations::{FieldDef, host::HostFieldPolicy},
    ids::FunctionRef,
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicUsize, Ordering},
};

struct FieldFixture {
    runtime: Runtime,
    owner: ExecutableModule,
    handle: HostRootHandle,
    receiver: RootedValue,
}

impl FieldFixture {
    fn new() -> Self {
        let mut runtime = Runtime::default();
        let receiver = layouts::host_root(&mut runtime, 1);
        let handle = runtime.host().root(HostObjectId(1)).unwrap();
        let name = "array-index.kgr";
        let bytecode = authored::compile(
            name,
            include_str!("../../../tests/fixtures/execution/array-index.kgr"),
            &[],
        );
        let program = load_bytecode(&mut runtime, name, bytecode.into_unverified()).unwrap();
        let owner = runtime.select_program(&program).unwrap();
        Self {
            runtime,
            owner,
            handle,
            receiver,
        }
    }

    fn bind(&self, binding: HostFieldBinding) -> BoundHostField {
        BoundHostField::new(
            binding,
            self.handle.type_id(),
            &FieldDef {
                name: "count".into(),
                ty: Ty::builtin(BuiltinType::I32),
                visibility: Visibility::Public,
                mutable: true,
                host_policy: Some(HostFieldPolicy { readable: true }),
            },
        )
        .unwrap()
    }
}

fn write(
    runtime: &mut Runtime,
    owner: &ExecutableModule,
    receiver: &RootedValue,
    field: &BoundHostField,
    value: i32,
) -> Result<(), RuntimeError> {
    let mut call = HostCallContext::new(runtime, &[])?;
    let receiver = call.import(receiver)?;
    field.write(&mut call, owner, &receiver, &ValueView::from(value))
}

#[test]
fn field_preparation_reenters_and_releases_both_borrows_on_failure() {
    let mut fixture = FieldFixture::new();
    let other = fixture
        .runtime
        .register_host_root(
            HostObjectId(2),
            fixture.handle.type_id(),
            fixture.handle.schema_epoch(),
        )
        .unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let target = Arc::new(AtomicI32::new(10));
    let prepare_attempts = attempts.clone();
    let prepare_target = target.clone();
    let nested_owner = fixture.owner.clone();
    let field = fixture.bind(
        HostFieldBinding::new(|_, _| panic!("a setter must not call the getter")).with_setter(
            move |call, root, input| {
                call.borrow_root(other, HostBorrowKind::Shared).unwrap();
                let text = call
                    .allocate_string("protected across reentry".into())
                    .unwrap();
                let result = reenter(
                    call,
                    &nested_owner,
                    FunctionRef::new(0),
                    ArgumentValues::scalars(&[]),
                )
                .unwrap();
                assert_eq!(result.as_i32(), Some(2));
                assert_eq!(
                    call.runtime().execution_root().unwrap().key(),
                    nested_owner.key()
                );
                call.runtime_mut().collect_garbage().unwrap();
                call.read_string(&text, |text| assert_eq!(text, "protected across reentry"))
                    .unwrap();
                let error = call.runtime_mut().retire_host_root(root).unwrap_err();
                assert_eq!(error.kind(), RuntimeErrorKind::HostBorrowConflict);
                if prepare_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(HostError::new("preparation declined"));
                }
                let next = input.as_i32().unwrap() + result.as_i32().unwrap();
                let target = prepare_target.clone();
                Ok(PreparedHostFieldWrite::new(move || {
                    target.store(next, Ordering::SeqCst)
                }))
            },
        ),
    );
    let roots = fixture.runtime.collected_gc_stats().root_registrations;
    let options = fixture.runtime.execution_options();
    let mut session = fixture
        .runtime
        .begin_execution(&fixture.owner, options)
        .unwrap();
    let error = write(
        session.runtime_mut(),
        &fixture.owner,
        &fixture.receiver,
        &field,
        20,
    )
    .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("preparation declined"));
    assert_eq!(target.load(Ordering::SeqCst), 10);
    assert_eq!(session.host_scope_count(), 0);
    {
        let scope = session.runtime_mut().host_scope(&[]).unwrap();
        for handle in [fixture.handle, other] {
            scope
                .borrows()
                .borrow_unique(handle.object_id(), handle.type_id())
                .unwrap();
        }
    }
    write(
        session.runtime_mut(),
        &fixture.owner,
        &fixture.receiver,
        &field,
        20,
    )
    .unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(target.load(Ordering::SeqCst), 22);
    assert_eq!(session.host_scope_count(), 0);
    assert_eq!(session.counters().current_call_depth, 0);
    assert!(!session.runtime().resources.native_stack_active());
    drop(session);
    assert_eq!(
        fixture.runtime.collected_gc_stats().root_registrations,
        roots
    );
}

#[test]
fn cancellation_discards_preparation_but_keeps_a_completed_field_commit() {
    let mut fixture = FieldFixture::new();
    let target = Arc::new(AtomicI32::new(10));
    for (cancel_in_prepare, expected) in [(true, 10), (false, 20)] {
        let cancellation = CancellationToken::default();
        let signal = cancellation.clone();
        let prepare_target = target.clone();
        let field = fixture.bind(
            HostFieldBinding::new(|_, _| panic!("a setter must not call the getter")).with_setter(
                move |_, _, input| {
                    if cancel_in_prepare {
                        signal.cancel();
                    }
                    let signal = signal.clone();
                    let target = prepare_target.clone();
                    let next = input.as_i32().unwrap();
                    Ok(PreparedHostFieldWrite::new(move || {
                        target.store(next, Ordering::SeqCst);
                        signal.cancel();
                    }))
                },
            ),
        );
        let mut options = fixture.runtime.execution_options();
        options.cancellation = cancellation;
        let mut session = fixture
            .runtime
            .begin_execution(&fixture.owner, options)
            .unwrap();
        let result = write(
            session.runtime_mut(),
            &fixture.owner,
            &fixture.receiver,
            &field,
            20,
        );
        if cancel_in_prepare {
            assert_eq!(result.unwrap_err().kind(), RuntimeErrorKind::Cancelled);
        } else {
            result.unwrap();
        }
        assert_eq!(target.load(Ordering::SeqCst), expected);
        assert_eq!(session.host_scope_count(), 0);
        assert_eq!(
            session.runtime_mut().gc_safepoint().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
        assert!(!session.runtime().is_quarantined());
    }
    fixture.runtime.retire_host_root(fixture.handle).unwrap();
}

#[test]
fn field_commit_panic_quarantines_only_the_affected_runtime() {
    let mut fixture = FieldFixture::new();
    let target = Arc::new(AtomicI32::new(10));
    let prepare_target = target.clone();
    let field = fixture.bind(
        HostFieldBinding::new(|_, _| panic!("a setter must not call the getter")).with_setter(
            move |_, _, input| {
                let next = input.as_i32().unwrap();
                let target = prepare_target.clone();
                Ok(PreparedHostFieldWrite::new(move || {
                    target.store(next, Ordering::SeqCst);
                    panic!("broken write commit");
                }))
            },
        ),
    );
    let roots = fixture.runtime.collected_gc_stats().root_registrations;
    let error = write(
        &mut fixture.runtime,
        &fixture.owner,
        &fixture.receiver,
        &field,
        20,
    )
    .unwrap_err();
    let fault = ErrorReason::EngineFault(EngineFault::HostWriteCommitPanicked);
    assert_eq!(error.reason(), &fault);
    assert_eq!(target.load(Ordering::SeqCst), 20);
    assert!(fixture.runtime.is_quarantined());
    assert_eq!(fixture.runtime.gc_stats().root_registrations, roots);
    assert_eq!(fixture.runtime.resources().counters().current_call_depth, 0);
    let options = fixture.runtime.execution_options();
    let error = fixture
        .runtime
        .execute_module(&fixture.owner, ProgramEntry::Main, options)
        .unwrap_err();
    assert_eq!(error.reason(), &fault);
    assert_eq!(fixture.runtime.gc_safepoint().unwrap_err().reason(), &fault);
    Runtime::default().gc_safepoint().unwrap();
}
