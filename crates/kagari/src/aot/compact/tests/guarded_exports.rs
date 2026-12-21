use super::{
    AotBackend, AotBuild, AotPolicy, BackendCounts, CancellationToken, CompactArtifact,
    TestDirectory,
};
use crate::{Engine, aot::AotBundle};
use kagari_core_image::PAIR;
use kagari_runtime::{
    compact::AotAdmissionError,
    native::bundled::{CompactProviders, installation::compact},
};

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
    AotBuild::prepare(stripped, AotBackend::Cranelift, &cancel)
        .unwrap()
        .unwrap()
        .publish(&output, &cancel)
        .unwrap();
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
                aot: 2,
                ..Default::default()
            },
        ),
        (
            other,
            BackendCounts {
                interpreted: 2,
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
        assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(3));
        assert_eq!(actor.call(root, (81.0,)).unwrap(), 9.0);
        assert_eq!(actor.take_backend_observation(), Some(expected));
        actor.start_backend_observation();
        assert_eq!(actor.call(ordinary, (41,)).unwrap(), 42);
        assert_eq!(
            actor.take_backend_observation(),
            Some(BackendCounts {
                aot: 1,
                ..Default::default()
            })
        );
    }
}
