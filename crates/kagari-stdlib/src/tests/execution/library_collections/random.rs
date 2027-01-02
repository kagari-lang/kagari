use super::linked_compact;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{DebugPoint, DriveStatus},
    error::RuntimeErrorKind,
};

// Seed-zero vectors from the SplitMix64 and Xoshiro256++ references.
const WORDS: [u64; 8] = [
    0x5317_5d61_490b_23df,
    0x61da_6f3d_c380_d507,
    0x5c0f_df91_ec9a_7bfc,
    0x02ee_bf8c_3bbe_5e1a,
    0x7eca_04eb_af4a_5eea,
    0x0543_c377_57f0_8d9a,
    0xdb74_90c7_5ab5_026e,
    0xd873_43e6_464b_c959,
];

#[test]
fn seeded_stream_commits_only_complete_samples_across_aliases() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "random.kgr",
        include_str!("../../../../tests/fixtures/execution/random.kgr"),
        &cancel,
    );
    let next = program.bind::<(), u64>("next_word").unwrap();
    let sample = program.bind::<(i64, i64), i64>("sample").unwrap();
    let reject = program.bind_async::<(), i64>("reject_prefix").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<bool>(),
        Some(true)
    );
    assert_eq!(
        WORDS,
        [(); 8].map(|()| actor.call_with_cancel(next, (), &cancel).unwrap())
    );

    let mut actor = program.runtime(Default::default());
    for bounds in [(0, 0), (i64::MAX, i64::MIN)] {
        let error = actor.call_with_cancel(sample, bounds, &cancel).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(
            error.to_string(),
            "native call failed: Rng range requires min < max"
        );
    }
    // For this span, the first seed-zero word is exactly the acceptance threshold.
    assert_eq!(
        actor
            .call_with_cancel(sample, (i64::MIN, 3_236_015_134_823_734_305), &cancel)
            .unwrap(),
        -3_236_015_134_823_734_305
    );
    for word in &WORDS[1..6] {
        assert_eq!(actor.call_with_cancel(next, (), &cancel).unwrap(), *word);
    }
    // At the widest span, the seventh word's offset exceeds i64::MAX.
    assert_eq!(
        actor
            .call_with_cancel(sample, (i64::MIN, i64::MAX), &cancel)
            .unwrap(),
        6_590_051_340_644_581_998
    );
    assert_eq!(actor.call_with_cancel(next, (), &cancel).unwrap(), WORDS[7]);

    let mut actor = program.runtime(Default::default());
    // This span rejects six words, then commits all seven advances at once.
    assert_eq!(
        actor
            .call_with_cancel(sample, (i64::MIN, 1), &cancel)
            .unwrap(),
        -2_633_320_696_210_193_811
    );
    assert_eq!(actor.call_with_cancel(next, (), &cancel).unwrap(), WORDS[7]);

    let mut actor = program.runtime(Default::default());
    let task = actor.submit_with_cancel(reject, (), &cancel).unwrap();
    let mut interrupted = false;
    let status = actor
        .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
            if !interrupted
                && matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong)
                && point.site(0).unwrap().function.declaration.name() == Some("draw")
            {
                task.cancel();
                interrupted = true;
            }
        })
        .unwrap();
    assert_eq!(status, DriveStatus::Idle);
    assert!(interrupted, "must cancel after a rejected word");
    assert_eq!(
        task.outcome().unwrap().result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    let expected = if EXECUTION_CANCELLATION {
        WORDS[0]
    } else {
        WORDS[7]
    };
    assert_eq!(actor.call_with_cancel(next, (), &cancel).unwrap(), expected);
}
