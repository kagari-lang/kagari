use super::{
    AotBackend, AotBuild, AotPolicy, BUILD_CONTRACT, BackendCounts, CancellationToken,
    CompactArtifact, MANIFEST_FILE, Opcode, RuntimeLimits, TestDirectory, bundle, check_handoff,
    compile, first_word, verify_deployment, write_manifest,
};
use crate::{Engine, aot::AotBundle};
use kagari_core_image::PAIR;
use kagari_runtime::{
    compact::{AotAdmissionError, Engine as RuntimeEngine},
    error::RuntimeErrorKind,
    native::bundled::{CompactProviders, installation::compact},
};
use rstest::rstest;
use std::{fs, num::NonZeroUsize, path::Path};

fn publish(stripped: CompactArtifact, output: &Path, cancel: &CancellationToken) {
    AotBuild::prepare(
        stripped,
        AotBackend::Cranelift {
            jobs: NonZeroUsize::new(4).unwrap(),
        },
        cancel,
    )
    .unwrap()
    .unwrap()
    .publish(output, cancel)
    .unwrap();
}

#[test]
fn reloadable_package_keeps_cross_module_value_calls_native() {
    let cancel = CancellationToken::default();
    let bytes = compile(&cancel).to_bytes(&cancel).unwrap();
    let stripped = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(stripped.source_package().is_none());
    let allocation = first_word(stripped.program(), "consume", Opcode::ArrayRepeatScalar);
    let read = first_word(stripped.program(), "advance", Opcode::ArrayGetRef);
    let dir = TestDirectory::new();
    let output = dir.0.join("bundle");
    publish(stripped, &output, &cancel);
    // SAFETY: the immutable bundle was produced here from the stripped fixture.
    let bundle = unsafe { AotBundle::load(&output, &cancel) }.unwrap();
    let program = bundle
        .link(&RuntimeEngine::default(), AotPolicy::RequireEntry, &cancel)
        .unwrap()
        .into_shared();
    check_handoff(
        &program,
        allocation,
        read,
        BackendCounts {
            aot: 2,
            ..Default::default()
        },
    );
    drop(program);

    // A valid subset of the manifest must not shift the DLL's row mapping.
    let mut shorter = bundle::decode_manifest(
        &fs::read(output.join(MANIFEST_FILE)).unwrap(),
        BUILD_CONTRACT,
    )
    .unwrap()
    .metadata()
    .clone();
    shorter.identity.bodies.remove(0);
    write_manifest(&output, &shorter);
    verify_deployment(&output, &cancel).unwrap();
    // SAFETY: the original trusted DLL is unchanged and no entry is invoked.
    let error = unsafe { AotBundle::load(&output, &cancel) }.unwrap_err();
    assert_eq!(error.0, "native entry count mismatch");
}

#[test]
fn independent_image_requires_ordinary_calls_before_entry() {
    let cancel = CancellationToken::default();
    let engine = Engine::builder().build().unwrap();
    let bytes = engine
        .export_bytes(include_str!("../../../../tests/fixtures/aot/core.kgr"))
        .unwrap();
    let stripped = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(stripped.source_package().is_none());
    let dir = TestDirectory::new();
    let output = dir.0.join("bundle");
    publish(stripped, &output, &cancel);
    // SAFETY: the freshly published fixture stays immutable across all installations.
    let load = || unsafe { AotBundle::load(&output, &cancel) }.unwrap();

    // Same declarations and byte content, independently verified provider.
    let separate = CompactArtifact::from_bytes(PAIR.0, &cancel).unwrap();
    let other = compact::install((&separate, PAIR.1), None, &cancel)
        .unwrap()
        .into_engine();
    let core = CompactProviders::core(&cancel).unwrap().into_engine();
    assert!(matches!(
        load().link(&other, AotPolicy::RequireEntry, &cancel),
        Err(AotAdmissionError::WrongEntry)
    ));

    for (installation, expected) in [
        (
            core,
            BackendCounts {
                aot: 25,
                ..Default::default()
            },
        ),
        (
            other,
            BackendCounts {
                interpreted: 25,
                ..Default::default()
            },
        ),
    ] {
        let program = load()
            .link(&installation, AotPolicy::AllowFallback, &cancel)
            .unwrap();
        let root = program.bind::<(f64,), f64>("root").unwrap();
        let ordinary = program.bind::<(i32,), i32>("ordinary").unwrap();
        let mut actor = program.runtime(Default::default());
        actor.start_backend_observation();
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(3)
        );
        assert_eq!(actor.call(root, (81.0,)).unwrap(), 9.0);
        let range = program.bind::<(f64, f64, f64), f64>("range").unwrap();
        for args in [(f64::NAN, 1., 0.), (0., f64::NAN, 1.)] {
            let error = actor.call(range, args).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert!(error.to_string().contains("min <= max"));
        }
        assert_eq!(
            actor.call(range, (-0., 0., -0.)).unwrap().to_bits(),
            (-0.0f64).to_bits()
        );
        assert!(actor.call(range, (f64::NAN, 0., 1.)).unwrap().is_nan());
        let narrow = program.bind::<(i8, i8, u32), i8>("narrow").unwrap();
        for (x, y, shift) in [(i8::MIN, -1, 32), (127, -2, u32::MAX)] {
            assert_eq!(
                actor.call(narrow, (x, y, shift)).unwrap(),
                x.saturating_mul(y).rotate_right(shift).wrapping_add(y)
            );
        }
        let wide = program.bind::<(u64, u64), u64>("wide").unwrap();
        assert_eq!(actor.call(wide, (u64::MAX, 2)).unwrap(), u64::MAX - 2);
        let extrema = program.bind::<(f32, f32), f32>("extrema").unwrap();
        assert_eq!(actor.call(extrema, (3., f32::NAN)).unwrap(), 3.);
        let read = program.bind::<(u64,), u8>("checked_read").unwrap();
        let error = actor.call(read, (1u64 << 32,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        assert_eq!(actor.call(read, (0,)).unwrap(), 255);
        let classify = program.bind::<(char,), u64>("classify").unwrap();
        // Vertical tab is excluded. U+00C1 aliases 'A' after a masked shift.
        for (ch, result) in [
            ('\t', 5),
            ('\u{b}', 1),
            ('\u{c}', 5),
            ('9', 9),
            ('A', 9),
            ('g', 1),
            ('\u{c1}', 1),
            ('\u{10000}', 2),
        ] {
            assert_eq!(actor.call(classify, (ch,)).unwrap(), result);
        }
        let transfer = program.bind::<(u64, u64, u64), i32>("transfer").unwrap();
        assert_eq!(actor.call(transfer, (2, 3, 0)).unwrap(), 0);
        for bad in [(1 << 32, 0, 1), (0, 3, 1), (1, 1, u64::MAX)] {
            let error = actor.call(transfer, bad).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        }
        assert_eq!(actor.call(transfer, (1, 2, 1)).unwrap(), -7);
        assert_eq!(actor.take_backend_observation(), Some(expected));
        actor.start_backend_observation();
        assert_eq!(actor.call(ordinary, (41,)).unwrap(), 42);
        // Offline pairs retain their Native imports. Neither body embeds
        // the result ordinals of the process that built this bundle.
        let div = program.bind::<(i64, i64), i64>("quotients").unwrap();
        assert_eq!(actor.call(div, (i64::MIN, -1)).unwrap(), -11 ^ 37);
        let pair = program.bind::<(i8, i8), i32>("signed_pair").unwrap();
        assert_eq!(
            actor.call(pair, (i8::MIN, -1)).unwrap(),
            -127 * 1024 - 128 + 512
        );
        assert_eq!(
            actor.take_backend_observation(),
            Some(BackendCounts {
                aot: 3,
                ..Default::default()
            })
        );

        // Both derived methods are ordinary exports, even with a separate Core image.
        let same_key = program.bind::<(i32, i32), bool>("same_key").unwrap();
        for (server, id, equal, frames) in [(2, 7, true, 3), (2, 8, false, 3), (-1, 7, false, 2)] {
            actor.start_backend_observation();
            assert_eq!(actor.call(same_key, (server, id)).unwrap(), equal);
            // A tag mismatch skips Key.eq inside Lookup<Key>.eq.
            assert_eq!(
                actor.take_backend_observation(),
                Some(BackendCounts {
                    aot: frames,
                    ..Default::default()
                })
            );
        }
    }
}

#[rstest]
#[case::reloadable_cranelift(AotBackend::Cranelift { jobs: NonZeroUsize::MIN })]
#[ignore = "requires KAGARI_LLVM_BIN and lld-link 23.x"]
#[case::static_llvm_package(AotBackend::Llvm)]
fn package_range_loops_execute_as_native_entries(#[case] backend: AotBackend) {
    let cancel = CancellationToken::default();
    let bytes = Engine::builder()
        .build()
        .unwrap()
        .export_bytes(include_str!(
            "../../../../tests/fixtures/aot/range-loop.kgr"
        ))
        .unwrap();
    let stripped = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(stripped.source_package().is_none());
    let dir = TestDirectory::new();
    let output = dir.0.join("bundle");
    AotBuild::prepare(stripped, backend, &cancel)
        .unwrap()
        .unwrap()
        .publish(&output, &cancel)
        .unwrap();
    // SAFETY: both producers build this immutable DLL from the test's own source.
    let bundle = unsafe { AotBundle::load(&output, &cancel) }.unwrap();
    let core = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = bundle
        .link(&core, AotPolicy::RequireEntry, &cancel)
        .unwrap();
    let open = program.bind::<(i32, i32), i32>("open").unwrap();
    let closed = program.bind::<(u64, u64), u64>("closed").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 0,
        ..Default::default()
    });
    actor.start_backend_observation();
    assert_eq!(actor.call(open, (-2, 5)).unwrap(), 7);
    assert_eq!(actor.call(open, (3, 3)).unwrap(), 0);
    let error = actor.call(open, (i32::MAX - 2, i32::MAX)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer overflow");
    assert_eq!(actor.call(closed, (u64::MAX, 0)).unwrap(), 0);
    assert_eq!(actor.call(closed, (u64::MAX, u64::MAX)).unwrap(), 1);
    assert_eq!(actor.call(closed, (u64::MAX - 1, u64::MAX)).unwrap(), 12);
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts {
            aot: 6,
            ..Default::default()
        })
    );
}
