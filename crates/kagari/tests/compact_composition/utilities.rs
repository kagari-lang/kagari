use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "std-bytes")]
use kagari_bytecode::word::Opcode;
#[cfg(feature = "std-bytes")]
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
#[cfg(feature = "std-digest")]
use kagari_runtime::compact::ConversionLimits;
use kagari_runtime::compact::Program;
#[cfg(feature = "std-bytes")]
use kagari_runtime::compact::{DriveStatus, gc_stress::Schedule};
#[cfg(any(feature = "std-bytes", feature = "std-digest"))]
use kagari_runtime::{compact::RuntimeLimits, error::RuntimeErrorKind};
use kagari_stdlib::{portable, selection::StdModule};

fn exercise(group: StdModule, name: &str, source: &str, extra: fn(&Program)) {
    let cancel = CancellationToken::default();
    let session = SourceSession::with_std_modules(None, [group], &cancel).unwrap();

    for (engine, jit) in engines(|| {
        portable::install(group.selection(), Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let artifact = build(&session, name, source);
        let bytes = artifact.to_bytes(&cancel).unwrap();
        for input in [artifact.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            let check = program.bind::<(), ()>("check").unwrap();
            let mut actor = program.runtime(Default::default());
            actor.start_backend_observation();
            actor.call(check, ()).unwrap();
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit, "{counts:?}");
            assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
            extra(&program);
        }
    }
}

#[cfg(feature = "std-bytes")]
fn check_number_writes(program: &Program) {
    let prepare = program.bind::<(bool,), ()>("prepare_numbers").unwrap();
    let number = program.bind::<(bool,), ()>("number").unwrap();
    let prefix = program.bind::<(bool,), ()>("prefix").unwrap();
    let interrupt = program
        .bind_async::<(bool,), ()>("interrupt_number")
        .unwrap();
    let mut limited = program.runtime(RuntimeLimits {
        max_heap_bytes: 2700,
        ..Default::default()
    });
    limited.call(prepare, (false,)).unwrap();
    let mut actor = program.runtime(Default::default());
    actor.call(prepare, (true,)).unwrap();
    for variable in [false, true] {
        let error = limited.call(number, (variable,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        limited.collect_idle().unwrap();
        limited.call(prefix, (false,)).unwrap();
        if EXECUTION_CANCELLATION {
            let task = actor.submit(interrupt, (variable,)).unwrap();
            let mut edges = 0;
            let name = if variable {
                "append_var"
            } else {
                "append_fixed"
            };
            let status = actor
                .drive_observed(&mut |point| {
                    if matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong)
                        && point.site(0).unwrap().function.declaration.name() == Some(name)
                    {
                        edges += 1;
                        if edges == 4 {
                            task.cancel();
                        }
                    }
                })
                .unwrap();
            assert_eq!(status, DriveStatus::Idle);
            assert_eq!(edges, 4);
            assert_eq!(
                task.outcome().unwrap().result().unwrap_err().kind(),
                RuntimeErrorKind::Cancelled
            );
            actor.collect_idle().unwrap();
            actor.call(prefix, (true,)).unwrap();
        }
    }
    actor.set_gc_stress(Schedule::Seeded(1));
    for variable in [false, true] {
        actor.call(number, (variable,)).unwrap();
    }
    let stats = actor.gc_stress_statistics().unwrap();
    assert_eq!((stats.opportunities, stats.hits), (0, 0));
}

#[cfg(feature = "std-bytes")]
fn check_failed_copies(program: &Program) {
    check_number_writes(program);
    let prepare = program.bind::<(), ()>("prepare").unwrap();
    let unchanged = program.bind::<(), ()>("unchanged").unwrap();
    let transfer = program.bind::<(bool,), ()>("transfer").unwrap();
    let interrupt = program.bind_async::<(bool,), ()>("interrupt").unwrap();
    // The input fits, but not another live copy of its 4 KiB payload.
    let mut limited = program.runtime(RuntimeLimits {
        max_heap_bytes: 6 * 1024,
        ..Default::default()
    });
    limited.call(prepare, ()).unwrap();
    for write in [false, true] {
        let error = limited.call(transfer, (write,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        limited.collect_idle().unwrap();
        limited.call(unchanged, ()).unwrap();
    }
    if !EXECUTION_CANCELLATION {
        return;
    }
    let mut actor = program.runtime(Default::default());
    actor.call(prepare, ()).unwrap();
    for write in [false, true] {
        let task = actor.submit(interrupt, (write,)).unwrap();
        let mut edges = 0;
        let status = actor
            .drive_observed(&mut |point| {
                if matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong) {
                    let site = point.location(0).unwrap();
                    let function = if write { "copy_bytes" } else { "read_bytes" };
                    if site.function().declaration.name() == Some(function) {
                        edges += 1;
                        if edges == 4 {
                            task.cancel();
                        }
                    }
                }
            })
            .unwrap();
        assert_eq!(status, DriveStatus::Idle);
        assert_eq!(edges, 4);
        assert_eq!(
            task.outcome().unwrap().result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
        actor.collect_idle().unwrap();
        actor.call(unchanged, ()).unwrap();
    }
}

#[cfg(feature = "std-digest")]
fn check_digest_limits(program: &Program) {
    let check = program.bind::<(), ()>("check").unwrap();
    let cancel = CancellationToken::default();
    for (max_depth, len) in [(0, 1), (1, 64)] {
        let limits = ConversionLimits {
            max_depth,
            max_nodes: 64,
            ..Default::default()
        };
        let mut actor = program
            .runtime(Default::default())
            .with_conversion_limits(limits);
        let error = actor
            .encode_value(vec![0u8; len], limits, &cancel)
            .err()
            .expect("owned arrays must still respect conversion limits");
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        actor.call(check, ()).unwrap();
    }

    let seed = program.bind::<(), ()>("seed").unwrap();
    let attempt = program.bind::<(), ()>("attempt").unwrap();
    let recover = program.bind::<(), ()>("recover").unwrap();
    // Admit the chunk but not the replacement state while both inputs are live.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096 + 256,
        ..Default::default()
    });
    actor.call(seed, ()).unwrap();
    actor.collect_idle().unwrap();
    let error = actor.call(attempt, ()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    actor.collect_idle().unwrap();
    actor.call(recover, ()).unwrap();
}

#[cfg(feature = "std-digest")]
#[test]
fn digest_vectors_and_independent_snapshots() {
    exercise(
        StdModule::Digest,
        "memory:///digest.kgr",
        include_str!("../fixtures/sdk/digest.kgr"),
        check_digest_limits,
    );
}

#[cfg(feature = "std-time")]
#[test]
fn duration_normalizes_only_arithmetic() {
    exercise(
        StdModule::Time,
        "memory:///duration.kgr",
        include_str!("../fixtures/sdk/duration.kgr"),
        |_| {},
    );
}

#[cfg(feature = "std-bytes")]
#[test]
fn binary_readers_and_writers_commit_complete_items() {
    exercise(
        StdModule::Bytes,
        "memory:///binary.kgr",
        include_str!("../fixtures/sdk/binary.kgr"),
        check_failed_copies,
    );
}

#[cfg(feature = "std-bytes")]
#[test]
fn encodings_require_canonical_alphabets_and_tails() {
    exercise(
        StdModule::Bytes,
        "memory:///encodings.kgr",
        include_str!("../fixtures/sdk/encodings.kgr"),
        |_| {},
    );
}
