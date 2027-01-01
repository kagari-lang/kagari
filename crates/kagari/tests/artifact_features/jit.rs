//! Standalone consumer: run a stripped artifact with `jit` and either cancellation policy.
use kagari::{
    JitMode,
    engine::{core_engine, with_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;

use std::{
    env, fs, thread,
    time::{Duration, Instant},
};

#[test]
fn required_entry_calls_a_native_provider_and_returns_a_root_without_source() {
    let expected_cancellation = env::var("KAGARI_EXPECT_EXECUTION_CANCELLATION")
        .expect("run check_features.py --jit-only to select the expected execution policy")
        .parse::<bool>()
        .expect("expected execution cancellation must be true or false");
    assert_eq!(
        EXECUTION_CANCELLATION, expected_cancellation,
        "the standalone consumer must use the requested SDK execution policy"
    );

    let cancel = CancellationToken::default();
    let path = env::var_os("KAGARI_JIT_ARTIFACT").expect("run check_features.py --jit-only");
    let artifact = CompactArtifact::from_bytes(&fs::read(path).unwrap(), &cancel).unwrap();
    let (product, source) = artifact.into_parts();
    assert!(source.is_none());

    let engine = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .require_jit_entry();
    let program = engine.link(product, &cancel).unwrap();
    let lookup = program
        .bind::<(i32, i32, u64), i32>("formatted_lookup")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let entries = actor.jit_entries();

    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    assert_eq!(
        actor.jit_entries(),
        entries + 2,
        "main and its array-returning callee must both enter JIT"
    );
    let before_scheduled = actor.jit_entries();
    let task = actor.start_entry_with_cancel(&cancel).unwrap();
    assert!(task.outcome().is_none());
    assert_eq!(
        actor.jit_entries(),
        before_scheduled,
        "admission must not execute main or its callee"
    );
    actor.drive_ready().unwrap();
    assert_eq!(
        task.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(42)
    );
    assert_eq!(
        actor.jit_entries() - before_scheduled,
        2,
        "scheduled main and its array-returning callee must both enter JIT"
    );

    let before_lookup = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(lookup, (9, -7, 1), &cancel)
            .unwrap(),
        -7
    );
    assert_eq!(
        actor.jit_entries(),
        before_lookup + 1,
        "the stripped formatting lookup must enter native code"
    );
}

#[test]
fn stripped_product_compiles_a_hot_entry_without_a_frontend() {
    let cancel = CancellationToken::default();
    let path = env::var_os("KAGARI_JIT_ARTIFACT").expect("run check_features.py --jit-only");
    let (product, source) = CompactArtifact::from_bytes(&fs::read(path).unwrap(), &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Tiered)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    assert!(!program.overflow_policy().is_checked());
    let step = program.bind::<(i32, i32), i32>("step").unwrap();
    let mut actor = program.runtime(Default::default());
    // One stripped release artifact must keep its policy across tiering.
    assert_eq!(actor.call_with_cancel(step, (i32::MAX, 1), &cancel).unwrap(), i32::MIN);
    assert_eq!(actor.call_with_cancel(step, (5, 6), &cancel).unwrap(), 11);
    assert_eq!(actor.jit_entries(), 0);
    let start = Instant::now();
    while actor.jit_entries() == 0 {
        assert_eq!(actor.call_with_cancel(step, (8, 9), &cancel).unwrap(), 17);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            program.tiered_stats()
        );
        thread::yield_now();
    }
    let stats = program.tiered_stats().unwrap();
    assert_eq!((stats.entries, stats.batches), (1, 1));
    assert!(stats.code_bytes > 0);
    assert_eq!(actor.jit_entries(), 1);
    assert_eq!(actor.call_with_cancel(step, (i32::MAX, 1), &cancel).unwrap(), i32::MIN);
    assert_eq!(actor.jit_entries(), 2);
}
