use crate::edit::editor;
use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, CheckedModule, SourceSession, export},
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::{JitMode, engine::with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{AdmissionMode, CompactArtifact, admit},
    word::Opcode,
};
use kagari_mir::passes::OptLevel;
use kagari_runtime::{
    compact::{
        DebugPoint, DriveStatus, FutureRoot, Program, RuntimeLimits, Step, StepMode, StringRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use rstest::rstest;

const PAIRS: &str = include_str!("../fixtures/embedding/async/compact-pairs.kgr");
const DEBUG_URI: &str = "memory:///async-debugger.kgr";
const V1: &str = include_str!("../fixtures/embedding/async/compact-debugger-v1.kgr");
const V2: &str = include_str!("../fixtures/embedding/async/compact-debugger-v2.kgr");
const HELPER_ENTRIES: u64 = if cfg!(all(feature = "jit", not(target_family = "wasm"))) {
    1
} else {
    0
};

fn link(checked: &CheckedModule, options: ArtifactOptions, cancel: &CancellationToken) -> Program {
    let bytes = export(checked, options).unwrap().to_bytes(cancel).unwrap();
    assert!(
        CompactArtifact::from_bytes(&bytes, cancel)
            .unwrap()
            .source_package()
            .is_none()
    );
    let product = admit(&bytes, &[], AdmissionMode::Debuggable, cancel).unwrap();
    assert!(product.lazy_diagnostics().is_none());
    let engine = core_engine(cancel).unwrap();
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    let engine = with_jit(engine, JitMode::Eager).unwrap();
    engine.link(product, cancel).unwrap()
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
    let (input, done) = actor.pending::<i32>().unwrap();
    let duplicate = actor
        .submit_with_cancel(ordered, (&input, &input), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = duplicate.outcome().unwrap();
    let error = outcome.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
    assert_eq!(error.to_string(), "invalid compact entry or arguments");
    assert!(error.location().is_some());

    let unchanged = actor.submit_with_cancel(take, (&input,), &cancel).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(done.complete(42).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(unchanged.outcome().unwrap().result().unwrap(), 42);

    let (left, left_done) = actor.pending::<i32>().unwrap();
    let (right, right_done) = actor.pending::<i32>().unwrap();
    let task = actor
        .submit_with_cancel(ordered, (&left, &right), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(right_done.complete(2).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    assert!(left_done.complete(1).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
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
    let (left, left_done) = actor.pending::<i32>().unwrap();
    let (right, right_done) = actor.pending::<i32>().unwrap();
    let failed = actor
        .submit_with_cancel(failed_pair, (&left, &right), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(right_done.complete(1).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let value = failed.outcome().unwrap().result().unwrap();
    assert_eq!(actor.borrow(&value).unwrap(), "right branch failed");
    assert!(
        !left_done.complete(7).unwrap(),
        "the failed pair retired its parked sibling"
    );

    // try_join forwards the scalar Err as-is. The synchronous reader
    // normally receives a boxed Result because success holds a tuple.
    let code = program.bind_async::<(i32,), i32>("failure_code").unwrap();
    let before = actor.jit_entries();
    let immediate = actor.submit_with_cancel(code, (-1,), &cancel).unwrap();
    assert_eq!(
        actor.jit_entries() - before,
        HELPER_ENTRIES,
        "submission enters only the failure_code factory"
    );
    let before = actor.jit_entries();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        actor.jit_entries() - before,
        3 * HELPER_ENTRIES,
        "two code factories and read_pair"
    );
    assert_eq!(immediate.outcome().unwrap().result().unwrap(), -1);

    let (left, left_done) = actor.pending::<i32>().unwrap();
    let (right, right_done) = actor.pending::<i32>().unwrap();
    let cancelled = actor
        .submit_with_cancel(ordered, (&left, &right), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    cancelled.cancel();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        cancelled.outcome().unwrap().result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    assert!(!left_done.complete(3).unwrap());
    assert!(!right_done.complete(4).unwrap());
}

#[test]
fn parked_collection_keeps_the_receiver_and_key_but_selects_the_current_put() {
    let source = include_str!("../fixtures/embedding/async/collection-entries.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new("memory:///collection-entries.kgr", source))
        .unwrap();
    let options = ArtifactOptions::default();
    let lowering = options.lowering.clone();
    let shared = link(&first, options, &cancel).into_shared();
    let build = shared
        .bind_async::<(FutureRoot<i32>,), i32>("build")
        .unwrap();
    let writes = shared.bind::<(), i32>("writes").unwrap();
    let adjust = shared
        .bind_async::<(FutureRoot<i32>,), i32>("adjust")
        .unwrap();
    let steps = shared.bind::<(), i32>("steps").unwrap();
    let mut actor = shared.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    });
    let (input, done) = actor.pending::<i32>().unwrap();
    let (other, discarded) = actor.pending::<i32>().unwrap();
    let task = actor.submit_with_cancel(build, (&input,), &cancel).unwrap();
    let cancelled = actor.submit_with_cancel(build, (&other,), &cancel).unwrap();
    let (delta, resume) = actor.pending::<i32>().unwrap();
    let adjustment = actor
        .submit_with_cancel(adjust, (&delta,), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(actor.call(steps, ()).unwrap(), 1, "only the key ran");
    assert_eq!(actor.call(writes, ()).unwrap(), 2);
    assert!(actor.parked_location(cancelled.debug_target(), 0).is_some());
    cancelled.cancel();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(
        cancelled.outcome().unwrap().result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    assert!(!discarded.complete(7).unwrap());
    assert!(actor.parked_location(cancelled.debug_target(), 0).is_none());

    // Neither the partially built tally nor the second key has a named binding yet.
    let garbage = "parked-collection".repeat(64);
    for _ in 0..256 {
        drop(actor.root_string_with_cancel(&garbage, &cancel).unwrap());
    }
    let successor = source
        .replace("key.n + value", "key.n + value + 100")
        .replace("tally.total + 10", "tally.total + 99")
        .replace("STEPS * 10 + 3", "STEPS * 10 + 5")
        .replace("STEPS * 10 + 4", "STEPS * 10 + 6")
        .replace(")] += {", ")] -= {");
    editor(&first, &lowering)(&shared, &successor);
    assert!(done.complete(5).unwrap());
    assert!(resume.complete(2).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    // The first put produced 23. The second uses the new +100, the caller keeps +10.
    assert_eq!(
        task.outcome().unwrap().result().unwrap(),
        23 * 10 + 4 + 5 + 100 + 10 + 1
    );
    assert_eq!(actor.call(writes, ()).unwrap(), 3);
    // Key 7, completed RHS, then the current getter and setter. The parked body keeps +=.
    assert_eq!(actor.call(steps, ()).unwrap(), 1256);
    assert_eq!(
        adjustment.outcome().unwrap().result().unwrap(),
        (10 + 7 + 2) * 10 + 7
    );
    let (new_delta, complete) = actor.pending::<i32>().unwrap();
    let fresh = actor
        .submit_with_cancel(adjust, (&new_delta,), &cancel)
        .unwrap();
    assert!(complete.complete(2).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        fresh.outcome().unwrap().result().unwrap(),
        (10 + 7 - 2) * 10 + 7
    );
}

#[test]
fn queued_factory_keeps_its_selected_body_and_same_handles_follow_publication() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new(DEBUG_URI, V1))
        .unwrap();
    let options = ArtifactOptions::default();
    let lowering = options.lowering.clone();
    let program = link(&first, options, &cancel);
    let work = program
        .bind_async::<(FutureRoot<i32>, i32), i32>("work")
        .unwrap();
    let helper = program.bind::<(i32,), i32>("helper").unwrap();
    let calls = program.bind::<(), i32>("calls").unwrap();
    let mut detached = program.runtime(Default::default());
    let shared = program.into_shared();
    let limits = RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    };
    let mut first_actor = shared.runtime(limits);
    let mut second_actor = shared.runtime(limits);
    assert_eq!(first_actor.call_with_cancel(calls, (), &cancel).unwrap(), 0);
    assert_eq!(
        second_actor.call_with_cancel(calls, (), &cancel).unwrap(),
        0
    );

    let (input, done) = first_actor.pending::<i32>().unwrap();
    let before = first_actor.jit_entries();
    let parked = first_actor
        .submit_with_cancel(work, (&input, 11), &cancel)
        .unwrap();
    assert_eq!(
        first_actor.jit_entries() - before,
        HELPER_ENTRIES,
        "only the cold factory can enter native code"
    );
    assert!(parked.outcome().is_none());
    let before = first_actor.jit_entries();
    assert_eq!(first_actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(first_actor.jit_entries() - before, HELPER_ENTRIES);
    assert!(parked.outcome().is_none());
    assert_eq!(first_actor.call_with_cancel(calls, (), &cancel).unwrap(), 1);

    let (cold_input, cold_done) = first_actor.pending::<i32>().unwrap();
    let before = first_actor.jit_entries();
    let queued = first_actor
        .submit_with_cancel(work, (&cold_input, 33), &cancel)
        .unwrap();
    assert!(cold_done.complete(7).unwrap());
    assert!(queued.outcome().is_none());
    assert_eq!(
        first_actor.jit_entries() - before,
        HELPER_ENTRIES,
        "only the cold factory can enter native code"
    );

    // Force collections while payload has no Rust/watch root: only the parked
    // resume retains [11, 37]. Its later result must read both saved elements.
    let garbage = "parked-frame-root".repeat(64);
    for _ in 0..256 {
        drop(
            first_actor
                .root_string_with_cancel(&garbage, &cancel)
                .unwrap(),
        );
    }

    editor(&first, &lowering)(&shared, V2);
    let (input, fresh_done) = second_actor.pending::<i32>().unwrap();
    let before = second_actor.jit_entries();
    let fresh = second_actor
        .submit_with_cancel(work, (&input, 22), &cancel)
        .unwrap();
    assert!(fresh_done.complete(7).unwrap());
    assert!(fresh.outcome().is_none());
    assert_eq!(second_actor.jit_entries() - before, HELPER_ENTRIES);

    let before = first_actor.jit_entries();
    assert_eq!(first_actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(first_actor.jit_entries() - before, 2 * HELPER_ENTRIES);
    // The cold v1 resume uses current helpers, but retains its +100 expression.
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 4167);
    assert!(parked.outcome().is_none());
    assert_eq!(first_actor.call_with_cancel(calls, (), &cancel).unwrap(), 3);

    let before = first_actor.jit_entries();
    assert!(done.complete(7).unwrap());
    assert!(parked.outcome().is_none());
    assert_eq!(first_actor.jit_entries(), before, "waking is not execution");
    assert_eq!(first_actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(first_actor.jit_entries() - before, HELPER_ENTRIES);
    // The parked v1 resume reads its pre-reload array and calls the v2 helper.
    assert_eq!(parked.outcome().unwrap().result().unwrap(), 2155);
    assert_eq!(first_actor.call_with_cancel(calls, (), &cancel).unwrap(), 4);

    let before = second_actor.jit_entries();
    assert_eq!(second_actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(second_actor.jit_entries() - before, 2 * HELPER_ENTRIES);
    assert_eq!(fresh.outcome().unwrap().result().unwrap(), 4556);
    assert_eq!(
        second_actor.call_with_cancel(calls, (), &cancel).unwrap(),
        2
    );
    assert_eq!(
        detached.call_with_cancel(helper, (7,), &cancel).unwrap(),
        17
    );
    assert_eq!(
        first_actor.call_with_cancel(helper, (7,), &cancel).unwrap(),
        2007
    );
    assert_eq!(
        second_actor
            .call_with_cancel(helper, (7,), &cancel)
            .unwrap(),
        2007
    );
}

#[rstest]
#[case::plain(OptLevel::None)]
#[case::debug(OptLevel::Debug)]
#[case::default_export(OptLevel::Release)]
fn parked_debugger_roots_keep_independent_steps_across_publication(#[case] level: OptLevel) {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new(DEBUG_URI, V1))
        .unwrap();
    let mut options = ArtifactOptions::default();
    if level == OptLevel::Release {
        assert_eq!(options.lowering.optimization.level, level);
    } else {
        options.lowering.optimization.level = level;
    }
    let lowering = options.lowering.clone();
    let shared = link(&first, options, &cancel).into_shared();
    let helper = shared.bind::<(i32,), i32>("helper").unwrap();
    let fault = shared
        .runtime(Default::default())
        .call(helper, (i32::MAX,))
        .unwrap_err();
    assert_eq!(fault.kind(), RuntimeErrorKind::ScriptTrap);
    let span = fault.location().unwrap().source().unwrap().span();
    assert_eq!(&V1[span.start as usize..span.end as usize], "value + 10");
    let work = shared
        .bind_async::<(FutureRoot<i32>, i32), i32>("work")
        .unwrap();
    let mut actor = shared.runtime(Default::default());
    let [(left, left_done), (right, right_done)] = [11, 22].map(|tag| {
        let (input, done) = actor.pending::<i32>().unwrap();
        (
            actor
                .submit_with_cancel(work, (&input, tag), &cancel)
                .unwrap(),
            done,
        )
    });
    let factories = 2 * HELPER_ENTRIES;
    assert_eq!(actor.jit_entries(), factories);
    let mut awaiting = [None, None];
    assert_eq!(
        actor
            .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
                if point.opcode() == Opcode::Await {
                    let index = usize::from(point.is_for(right.debug_target()));
                    assert!(point.is_for([left.debug_target(), right.debug_target()][index]));
                    assert!(
                        awaiting[index]
                            .replace(point.location(0).unwrap())
                            .is_none()
                    );
                    assert!(point.watch(0, "reply").unwrap().ty().is_none());
                    assert_eq!(
                        point.watch(0, "payload").unwrap().ty().is_some(),
                        level != OptLevel::Release
                    );
                }
            })
            .unwrap(),
        DriveStatus::Waiting
    );
    assert_eq!(
        actor.jit_entries(),
        factories,
        "observed helpers stay interpreted"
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
        if level == OptLevel::Release {
            assert!(watched.ty().is_none());
            continue;
        }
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

    editor(&first, &lowering)(&shared, V2);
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
            let reply = point.watch(0, "reply").unwrap();
            assert!(watched[index].replace(reply.scalar::<i32>()).is_none());
            if level == OptLevel::Release {
                assert!(reply.ty().is_none(), "Release omits local watches");
            }
        }
        if point.site(0).unwrap().function.declaration.name() == Some("helper") {
            assert_ne!(point.site(0).unwrap().image_id, locations[index].image_id());
            assert_eq!(point.site(1).unwrap().image_id, locations[index].image_id());
        }
    };
    assert!(right_done.complete(5).unwrap());
    assert_eq!(
        actor.drive_observed(&mut replace_observer).unwrap(),
        DriveStatus::Waiting
    );
    assert_eq!(
        actor.jit_entries(),
        factories,
        "observed v2 helper stays interpreted"
    );
    assert!(left.outcome().is_none());
    assert_eq!(right.outcome().unwrap().result().unwrap(), 2164);
    assert!(left_done.complete(7).unwrap());
    assert_eq!(
        actor.drive_observed(&mut replace_observer).unwrap(),
        DriveStatus::Idle
    );
    assert_eq!(
        actor.jit_entries(),
        factories,
        "the entire observed drive excludes JIT"
    );
    assert_eq!(left.outcome().unwrap().result().unwrap(), 2155);
    let expected = if level == OptLevel::Release {
        [None, None]
    } else {
        [Some(7), Some(5)]
    };
    assert_eq!(watched.map(Option::unwrap), expected);
    for (step, original) in steps.map(Option::unwrap).into_iter().zip(locations) {
        assert_eq!(
            (step.image_id(), step.epoch(), step.body_index()),
            (original.image_id(), original.epoch(), original.body_index())
        );
        assert!(step.word_pc() > original.word_pc());
    }
}

#[test]
fn retained_reads_follow_the_selected_helper_after_a_collecting_update() {
    const URI: &str = "memory:///selected-effects.kgr";
    const SOURCE: &str = include_str!("../fixtures/embedding/async/selected-effects.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new(URI, SOURCE))
        .unwrap();
    let options = ArtifactOptions::default();
    let lowering = options.lowering.clone();
    let shared = link(&first, options, &cancel).into_shared();
    let run = shared.bind::<(bool, i32), i32>("run").unwrap();
    let claim = shared.bind::<(i32,), i32>("claim").unwrap();
    let indirect = shared.bind::<(i32,), i32>("indirect").unwrap();
    let saved = shared.bind::<(), i32>("saved").unwrap();
    let parked = shared
        .bind_async::<(FutureRoot<i32>,), i32>("parked")
        .unwrap();
    let mut actor = shared.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    });
    assert_eq!(actor.call_with_cancel(run, (true, 2), &cancel).unwrap(), 17);
    assert_eq!(actor.jit_entries() != 0, HELPER_ENTRIES != 0);
    let fault = actor
        .call_with_cancel(run, (true, i32::MAX), &cancel)
        .unwrap_err();
    assert_eq!(fault.kind(), RuntimeErrorKind::ScriptTrap);
    let at = fault.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("calculate"));
    assert_eq!(at.word_pc(), 0);
    assert_eq!(actor.call_with_cancel(saved, (), &cancel).unwrap(), 17 + 4);
    assert_eq!(actor.call(claim, (2,)).unwrap(), 4);
    assert_eq!(actor.call(indirect, (2,)).unwrap(), 7 + 7 + 7);
    if HELPER_ENTRIES == 0 {
        // Observation must still visit indirect, relay and leaf separately.
        actor.start_backend_observation();
        assert_eq!(actor.call(indirect, (2,)).unwrap(), 7 + 7 + 7);
        assert_eq!(actor.take_backend_observation().unwrap().interpreted, 3);
    }
    let error = actor.call(indirect, (i32::MAX,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        error.location().unwrap().function().declaration.name(),
        Some("indirect")
    );
    let (input, done) = actor.pending::<i32>().unwrap();
    let task = actor
        .submit_with_cancel(parked, (&input,), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());

    // Force collection between the two reads, with the mutation target
    // live throughout. Distinguish the retained bodies from fresh ones.
    let successor = SOURCE
        .replace(
            "x + 1",
            "enemy.hp = 19;
        var i = 0;
        while i < 4096 {
            val row = [i];
            i = row[0] + 1;
        }
        x + 1",
        )
        // The selected arm now calls the collecting helper, commits one
        // increment and can still trap. A replay would increment twice.
        .replace(
            "x + x",
            "CLAIMS.hp += calculate(Player { hp: 0 }, 0); x + x + CLAIMS.hp",
        )
        .replace("before + p.hp + d", "before + p.hp + d + 100")
        // Neither indirect nor relay changes. Only leaf invalidates
        // the transitive proof that ACTIVE.hp survives the call.
        .replace("x + 3", "player.hp = 19; x + 4");
    editor(&first, &lowering)(&shared, &successor);
    assert!(done.complete(2).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(task.outcome().unwrap().result().unwrap(), 29 + 4 + 1);
    assert_eq!(
        actor.call_with_cancel(saved, (), &cancel).unwrap(),
        29 + 4 + 2
    );
    let error = actor.call(claim, (i32::MAX,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        error.location().unwrap().function().declaration.name(),
        Some("award")
    );
    assert_eq!(actor.call(claim, (0,)).unwrap(), 4);
    assert_eq!(actor.call(indirect, (2,)).unwrap(), 7 + 19 + 8);
    assert_eq!(actor.call_with_cancel(run, (true, 2), &cancel).unwrap(), 29);
    assert_eq!(
        actor.call_with_cancel(run, (false, 2), &cancel).unwrap(),
        17
    );
}
