//! A source-free actor keeps the child's exact fault when independent waiters observe it.
use crate::engine::{
    core_engine,
    source::{ArtifactOptions, SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, program::contract::BodyRole, word::Operands};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_runtime::{
    compact::{
        AsyncBoundary, DriveStatus, FutureRoot, Location, Program, TaskCancellation, TaskEvent,
        TaskScopeRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use rstest::rstest;

const SOURCE: &str =
    include_str!("../../../tests/fixtures/embedding/async/compact-failure-provenance.kgr");

fn source_expression(location: &Location) -> &'static str {
    let source = location.source().unwrap();
    assert!(source.uri().ends_with("async-diagnostic.kgr"));
    let span = source.span();
    &SOURCE[span.start as usize..span.end as usize]
}

fn linked<const N: usize>(
    retain_source: bool,
    cancel: &CancellationToken,
    factories: [&str; N],
) -> (Program, [ConcreteFunctionIdentity; N]) {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("async-diagnostic.kgr", SOURCE))
        .unwrap();
    let options = ArtifactOptions {
        retain_source,
        ..Default::default()
    };
    let bytes = export(&checked, options).unwrap().to_bytes(cancel).unwrap();
    let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert_eq!(source.is_some(), retain_source);
    // Resolve each expected resume body from its factory in the delivered graph.
    // The observers have identical await expressions but distinct targets.
    let graph = product.program();
    let root = &graph.modules[graph.root.index()].identity;
    let resumes = factories.map(|name| {
        let factory = graph
            .functions
            .iter()
            .position(|body| {
                body.role == BodyRole::Ordinary
                    && body.identity.declaration.module() == root
                    && body.identity.declaration.name() == Some(name)
            })
            .unwrap();
        let target = product
            .instructions(FunctionRef::new(factory))
            .unwrap()
            .iter()
            .find_map(|op| match op.operands {
                Operands::MakeFuture { target, .. } => Some(target),
                _ => None,
            })
            .unwrap();
        let resume = &graph.functions[target as usize];
        assert_eq!(resume.role, BodyRole::Resume);
        resume.identity.clone()
    });
    (
        core_engine(cancel).unwrap().link(product, cancel).unwrap(),
        resumes,
    )
}

#[rstest]
#[case::stripped(false)]
#[case::attached(true)]
fn compact_task_dependents_keep_the_cached_producer_failure(#[case] retain_source: bool) {
    let cancel = CancellationToken::default();
    let (program, [crash, observe_body, other_body]) =
        linked(retain_source, &cancel, ["crash", "observe", "other"]);
    assert_ne!(observe_body, other_body);
    let mut actor = program.runtime(Default::default());
    let submit = program
        .bind::<(TaskScopeRoot, FutureRoot<i32>), bool>("submit")
        .unwrap();
    let relay = program.bind::<(TaskScopeRoot,), bool>("relay").unwrap();
    let cancel_current = program.bind::<(), ()>("cancel_current").unwrap();
    let observe = program.bind_async::<(), i32>("observe").unwrap();
    let other = program.bind_async::<(), i32>("other").unwrap();
    let scope = actor.task_scope();
    let capability = scope.handle(&mut actor).unwrap();
    let (input, complete) = actor.pending::<i32>().unwrap();
    assert!(
        actor
            .call_with_cancel(submit, (&capability, &input), &cancel)
            .unwrap()
    );
    let [left, right] =
        [observe, other].map(|waiter| actor.submit_with_cancel(waiter, (), &cancel).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(complete.complete(4).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let late = actor.submit_with_cancel(observe, (), &cancel).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);

    let mut producer_site = None;
    let mut source_task = None;
    for (waiter, observer) in [
        (left, &observe_body),
        (right, &other_body),
        (late, &observe_body),
    ] {
        let outcome = waiter.outcome().unwrap();
        let error = outcome.result().unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert!(error.to_string().contains("Task dependency terminated"));
        let location = error.location().unwrap();
        assert_eq!(location.function(), &crash);
        assert_eq!(source_expression(location), "10 / (value - 4)");
        let site = (
            location.image_id(),
            location.body_index(),
            location.word_pc(),
        );
        assert_eq!(*producer_site.get_or_insert(site), site);
        let boundaries = error.async_boundaries().collect::<Vec<_>>();
        let [
            AsyncBoundary::Spawn {
                task: producer,
                site: Some(spawn),
            },
            AsyncBoundary::Await { task, site: wait },
        ] = boundaries.as_slice()
        else {
            panic!("expected exact producer and observer sites, got {boundaries:?}");
        };
        assert_eq!(error.source_task(), Some(*producer));
        assert_eq!(error.source_cancellation(), None);
        assert_eq!(*source_task.get_or_insert(*producer), *producer);
        assert_eq!(producer, task);
        assert_eq!(source_expression(spawn), "scope.spawn(crash(input))");
        assert_eq!(source_expression(wait), "task.await");
        assert_eq!(wait.function(), observer);
        assert_eq!(error.omitted_async_boundaries(), 0);
    }
    let Some(TaskEvent::Failed(reported)) = actor.take_task_event() else {
        panic!("a failure already observed by script must still be reported");
    };
    assert_eq!(Some(reported.task), source_task);
    assert_eq!(reported.source_task(), reported.task);
    assert_eq!(reported.scope, scope.id());
    assert_eq!(reported.error().kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(reported.error().to_string(), "integer division by zero");
    assert_eq!(reported.async_boundaries().len(), 1);
    assert!(actor.take_task_event().is_none());

    let (input, complete) = actor.pending::<i32>().unwrap();
    assert!(
        actor
            .call_with_cancel(submit, (&capability, &input), &cancel)
            .unwrap()
    );
    for _ in 0..20 {
        assert!(
            actor
                .call_with_cancel(relay, (&capability,), &cancel)
                .unwrap()
        );
    }
    let chained = actor.submit_with_cancel(observe, (), &cancel).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(complete.complete(4).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = chained.outcome().unwrap();
    let error = outcome.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        source_expression(error.location().unwrap()),
        "10 / (value - 4)"
    );
    assert_ne!(source_task, error.source_task());
    let boundaries = error.async_boundaries().collect::<Vec<_>>();
    assert_eq!(boundaries.len(), 32);
    assert_eq!(error.omitted_async_boundaries(), 10);
    let AsyncBoundary::Spawn {
        task: first,
        site: Some(spawn),
    } = boundaries[0]
    else {
        panic!("the boundary budget must keep the first producer");
    };
    assert_eq!(Some(*first), error.source_task());
    assert_eq!(source_expression(spawn), "scope.spawn(crash(input))");
    for &[from, to] in boundaries.as_chunks::<2>().0 {
        let (AsyncBoundary::Spawn { task: producer, .. }, AsyncBoundary::Await { task, site }) =
            (from, to)
        else {
            panic!("each forwarded failure keeps the Spawn/Await order");
        };
        assert_eq!(producer, task);
        assert_eq!(source_expression(site), "previous.await");
    }

    for cause in [TaskCancellation::ScopeClose, TaskCancellation::Explicit] {
        let scope = actor.task_scope();
        let capability = scope.handle(&mut actor).unwrap();
        let peer_scope = actor.task_scope();
        let peer = peer_scope.handle(&mut actor).unwrap();
        let (input, complete) = actor.pending::<i32>().unwrap();
        assert!(
            actor
                .call_with_cancel(submit, (&capability, &input), &cancel)
                .unwrap()
        );
        if cause == TaskCancellation::Explicit {
            actor.call_with_cancel(cancel_current, (), &cancel).unwrap();
        }
        assert!(actor.call_with_cancel(relay, (&peer,), &cancel).unwrap());
        scope.close(&mut actor).unwrap();
        let dependent = actor.submit_with_cancel(observe, (), &cancel).unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        let outcome = dependent.outcome().unwrap();
        let error = outcome.result().unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
        assert_eq!(error.source_cancellation(), Some(cause));
        assert_eq!(error.async_boundaries().len(), 4);
        assert_eq!(error.location().unwrap().function(), &observe_body);
        // The cancelled producer never entered its frame to claim this
        // separate cold input. Completing the input cannot restart the Task.
        assert!(complete.complete(4).unwrap());
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    }
}

#[test]
fn compact_task_event_overflow_releases_capacity_and_scope_teardown_publishes_once() {
    let cancel = CancellationToken::default();
    let (program, [crash]) = linked(false, &cancel, ["crash"]);
    let mut actor = program.runtime(Default::default());
    let submit = program
        .bind::<(TaskScopeRoot, FutureRoot<i32>), bool>("submit")
        .unwrap();
    let business = program
        .bind::<(TaskScopeRoot,), bool>("submit_business_error")
        .unwrap();
    let scope = actor.task_scope();
    let capability = scope.handle(&mut actor).unwrap();

    assert!(
        actor
            .call_with_cancel(business, (&capability,), &cancel)
            .unwrap()
    );
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(
        actor.take_task_event().is_none(),
        "a returned Err is a successful Task"
    );

    for _ in 0..258 {
        let (input, complete) = actor.pending::<i32>().unwrap();
        assert!(
            actor
                .call_with_cancel(submit, (&capability, &input), &cancel)
                .unwrap()
        );
        assert!(complete.complete(4).unwrap());
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    }
    let Some(TaskEvent::Failed(first)) = actor.take_task_event() else {
        panic!("an unawaited producer failure must be reported");
    };
    let origin = first.origin.as_ref().unwrap();
    assert_eq!(origin.callable.as_ref(), &crash);
    assert_eq!(origin.image_id, first.site.as_ref().unwrap().image_id());
    assert_eq!(first.scope, scope.id());
    for offset in 1..256 {
        let Some(TaskEvent::Failed(event)) = actor.take_task_event() else {
            panic!("the bounded queue must deliver retained failures in order");
        };
        assert_eq!(event.task, first.task + offset);
        assert_eq!(event.scope, first.scope);
    }
    assert!(matches!(
        actor.take_task_event(),
        Some(TaskEvent::Suppressed { count: 2 })
    ));
    assert!(actor.take_task_event().is_none());

    let peer = actor.task_scope();
    let peer_id = peer.id();
    let handle = peer.handle(&mut actor).unwrap();
    let (input, complete) = actor.pending::<i32>().unwrap();
    assert!(
        actor
            .call_with_cancel(submit, (&handle, &input), &cancel)
            .unwrap()
    );
    drop(peer);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let Some(TaskEvent::Failed(closed)) = actor.take_task_event() else {
        panic!("scope drop must report its unfinished Task");
    };
    assert_ne!(closed.scope, first.scope);
    assert_eq!(closed.scope, peer_id);
    assert_eq!(
        closed.source_cancellation(),
        Some(TaskCancellation::ScopeClose)
    );
    assert_eq!(closed.error().kind(), RuntimeErrorKind::Cancelled);
    assert!(
        closed.error().location().is_none(),
        "the cancelled body never ran"
    );
    assert!(closed.origin.is_some());
    assert!(closed.site.is_some());
    assert!(complete.complete(4).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(actor.take_task_event().is_none());
    drop((scope, actor, program));

    assert_eq!(first.error().to_string(), "integer division by zero");
    assert_eq!(
        source_expression(first.site.as_ref().unwrap()),
        "scope.spawn(crash(input))"
    );
}
