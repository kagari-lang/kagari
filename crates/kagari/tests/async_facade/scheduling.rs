use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, CheckedModule, SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{artifact::CompactArtifact, word::Opcode};
use kagari_mir::passes::OptLevel;
use kagari_runtime::{
    compact::{DebugPoint, DriveStatus, FutureRoot, Program, Runtime, Step, StepMode, StringRoot},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use rstest::rstest;

const PAIRS: &str = include_str!("../fixtures/embedding/async/compact-pairs.kgr");
const DEBUG_URI: &str = "memory:///async-debugger.kgr";
const V1: &str = include_str!("../fixtures/embedding/async/compact-debugger-v1.kgr");
const V2: &str = include_str!("../fixtures/embedding/async/compact-debugger-v2.kgr");

fn link(checked: &CheckedModule, options: ArtifactOptions, cancel: &CancellationToken) -> Program {
    let bytes = export(checked, options).unwrap().to_bytes(cancel).unwrap();
    let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    core_engine(cancel).unwrap().link(product, cancel).unwrap()
}

fn pairs(cancel: &CancellationToken) -> Program {
    let source = SourceSession::core(None, cancel).unwrap();
    let checked = source
        .compile_source(SourceFile::new("async-pairs.kgr", PAIRS))
        .unwrap();
    link(&checked, Default::default(), cancel)
}

#[test]
fn join_claims_both_branches_together_and_retains_input_order() {
    let cancel = CancellationToken::default();
    let program = pairs(&cancel);
    let ordered = program
        .bind_async::<(FutureRoot<i32>, FutureRoot<i32>), i32>("ordered")
        .unwrap();
    let take = program
        .bind_async::<(FutureRoot<i32>,), i32>("take")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let (input, done) = actor.pending_scalar::<i32>().unwrap();
    let duplicate = actor.submit(ordered, (&input, &input), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    let outcome = duplicate.outcome().unwrap();
    let error = outcome.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
    assert_eq!(error.to_string(), "invalid compact entry or arguments");
    assert!(error.location().is_some());

    let unchanged = actor.submit(take, (&input,), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(done.complete(42).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_eq!(unchanged.outcome().unwrap().result().unwrap(), 42);

    let (left, left_done) = actor.pending_scalar::<i32>().unwrap();
    let (right, right_done) = actor.pending_scalar::<i32>().unwrap();
    let task = actor.submit(ordered, (&left, &right), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(right_done.complete(2).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    assert!(left_done.complete(1).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 102);
}

#[test]
fn try_join_failure_and_parent_cancellation_retire_parked_siblings() {
    let cancel = CancellationToken::default();
    let program = pairs(&cancel);
    let failed_pair = program
        .bind_async::<(FutureRoot<i32>, FutureRoot<i32>), StringRoot>("failed_pair")
        .unwrap();
    let ordered = program
        .bind_async::<(FutureRoot<i32>, FutureRoot<i32>), i32>("ordered")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let (left, left_done) = actor.pending_scalar::<i32>().unwrap();
    let (right, right_done) = actor.pending_scalar::<i32>().unwrap();
    let failed = actor.submit(failed_pair, (&left, &right), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(right_done.complete(1).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    let value = failed.outcome().unwrap().result().unwrap();
    assert_eq!(actor.string(&value).unwrap(), "right branch failed");
    assert!(
        !left_done.complete(7).unwrap(),
        "the failed pair retired its parked sibling"
    );

    let (left, left_done) = actor.pending_scalar::<i32>().unwrap();
    let (right, right_done) = actor.pending_scalar::<i32>().unwrap();
    let cancelled = actor.submit(ordered, (&left, &right), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    cancelled.cancel();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_eq!(
        cancelled.outcome().unwrap().result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    assert!(!left_done.complete(3).unwrap());
    assert!(!right_done.complete(4).unwrap());
}

#[test]
fn queued_factory_keeps_its_selected_body_and_same_handles_follow_publication() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new(DEBUG_URI, V1))
        .unwrap();
    let program = link(&first, Default::default(), &cancel);
    let work = program
        .bind_async::<(FutureRoot<i32>, i32), i32>("work")
        .unwrap();
    let helper = program.bind::<(i32,), i32>("helper").unwrap();
    let mut detached = program.runtime(Default::default());
    let shared = program.into_shared();
    let mut first_actor = shared.runtime(Default::default());
    let mut second_actor = shared.runtime(Default::default());
    let (input, done) = first_actor.pending_scalar::<i32>().unwrap();
    let queued = first_actor.submit(work, (&input, 11), &cancel).unwrap();
    assert!(done.complete(7).unwrap());
    assert!(queued.outcome().is_none());
    assert_eq!(first_actor.drive_bounded(0).unwrap(), DriveStatus::Runnable);

    let checked = session
        .check_file_replacement(&first, DEBUG_URI.into(), V2.into(), &cancel)
        .unwrap();
    shared
        .publish(
            session
                .prepare_update(&shared, &checked, &Default::default())
                .unwrap(),
        )
        .unwrap();
    let (input, done) = second_actor.pending_scalar::<i32>().unwrap();
    let fresh = second_actor.submit(work, (&input, 22), &cancel).unwrap();
    assert!(done.complete(7).unwrap());
    assert_eq!(first_actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_eq!(second_actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 2107);
    assert_eq!(fresh.outcome().unwrap().result().unwrap(), 2507);
    assert_eq!(detached.call(helper, (7,), &cancel).unwrap(), 17);
    assert_eq!(first_actor.call(helper, (7,), &cancel).unwrap(), 2007);
    assert_eq!(second_actor.call(helper, (7,), &cancel).unwrap(), 2007);
}

fn observed(actor: &mut Runtime, observer: &mut dyn FnMut(&mut DebugPoint<'_, '_>)) -> DriveStatus {
    for _ in 0..32 {
        let status = actor.drive_observed(8, observer).unwrap();
        if status != DriveStatus::Runnable {
            return status;
        }
    }
    panic!("observed actor did not settle within 256 transfers");
}

#[rstest]
#[case::plain(OptLevel::None)]
#[case::release(OptLevel::Release)]
fn parked_debugger_roots_keep_independent_steps_across_publication(#[case] level: OptLevel) {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new(DEBUG_URI, V1))
        .unwrap();
    let mut options = ArtifactOptions::default();
    options.lowering.optimization.level = level;
    let lowering = options.lowering.clone();
    let shared = link(&first, options, &cancel).into_shared();
    let work = shared
        .bind_async::<(FutureRoot<i32>, i32), i32>("work")
        .unwrap();
    let mut actor = shared.runtime(Default::default());
    let [(left, left_done), (right, right_done)] = [11, 22].map(|tag| {
        let (input, done) = actor.pending_scalar::<i32>().unwrap();
        (actor.submit(work, (&input, tag), &cancel).unwrap(), done)
    });
    let mut awaiting = [None, None];
    assert_eq!(
        observed(&mut actor, &mut |point| {
            if point.opcode() == Opcode::Await {
                let index = usize::from(point.is_for(right.debug_target()));
                assert!(point.is_for([left.debug_target(), right.debug_target()][index]));
                assert!(
                    awaiting[index]
                        .replace(point.location(0).unwrap())
                        .is_none()
                );
                assert!(point.watch(0, "reply").unwrap().ty().is_none());
            }
        }),
        DriveStatus::Waiting
    );
    let locations = awaiting.map(Option::unwrap);
    for (task, location, tag) in [(&left, &locations[0], 11), (&right, &locations[1], 22)] {
        let parked = actor.parked_location(task.debug_target(), 0).unwrap();
        assert_eq!(
            (parked.image_id(), parked.body_index(), parked.word_pc()),
            (
                location.image_id(),
                location.body_index(),
                location.word_pc()
            )
        );
        let source = parked.source().unwrap();
        let span = source.span();
        assert_eq!(&V1[span.start as usize..span.end as usize], "input.await");
        let watched = actor
            .watch_parked(task.debug_target(), 0, "payload")
            .unwrap();
        let payload = watched.indexed_root().unwrap();
        assert_eq!(
            actor
                .reflect_get_index::<i32>(&payload, 0, &cancel)
                .unwrap(),
            tag
        );
        assert_eq!(
            actor
                .reflect_get_index::<i32>(&payload, 1, &cancel)
                .unwrap(),
            37
        );
    }

    let checked = session
        .check_file_replacement(&first, DEBUG_URI.into(), V2.into(), &cancel)
        .unwrap();
    shared
        .publish(
            session
                .prepare_update(&shared, &checked, &lowering)
                .unwrap(),
        )
        .unwrap();
    let mut left_step = Step::new(left.debug_target(), StepMode::Over { frame_count: 1 });
    let mut right_step = Step::new(right.debug_target(), StepMode::Into);
    let mut steps = [None, None];
    let mut watched = [None, None];
    let mut replace_observer = |point: &mut DebugPoint<'_, '_>| {
        let index = usize::from(point.is_for(right.debug_target()));
        if left_step.observe(point) || right_step.observe(point) {
            assert!(steps[index].replace(point.location(0).unwrap()).is_none());
        }
        if point.opcode() == Opcode::CallDirect && point.frame_count() == 1 {
            assert_eq!(point.site(0).unwrap().image_id, locations[index].image_id());
            watched[index] = point.watch(0, "reply").unwrap().scalar::<i32>();
        }
        if point.site(0).unwrap().function.declaration.name() == Some("helper") {
            assert_ne!(point.site(0).unwrap().image_id, locations[index].image_id());
            assert_eq!(point.site(1).unwrap().image_id, locations[index].image_id());
        }
    };
    assert!(right_done.complete(5).unwrap());
    assert_eq!(
        observed(&mut actor, &mut replace_observer),
        DriveStatus::Waiting
    );
    assert!(left.outcome().is_none());
    assert_eq!(right.outcome().unwrap().result().unwrap(), 2105);
    assert!(left_done.complete(7).unwrap());
    assert_eq!(
        observed(&mut actor, &mut replace_observer),
        DriveStatus::Idle
    );
    assert_eq!(left.outcome().unwrap().result().unwrap(), 2107);
    assert_eq!(watched, [Some(7), Some(5)]);
    for (step, original) in steps.map(Option::unwrap).into_iter().zip(locations) {
        assert_eq!(
            (step.image_id(), step.epoch(), step.body_index()),
            (original.image_id(), original.epoch(), original.body_index())
        );
        assert!(step.word_pc() > original.word_pc());
    }
}
