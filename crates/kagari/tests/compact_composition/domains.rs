//! Ordinary path dependencies must work without a compiler in the deployed actor.
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::JitMode;
use kagari::{
    ArtifactInput, ArtifactKind, DriveStatus, Engine, Error, PackageInput, Program,
    RuntimeErrorKind, RuntimeLimits, StdModule,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_package::{modules::VirtualSources, project::ProjectInputs};
use rstest::rstest;
use std::{fs, path::Path, sync::Arc};

fn check(
    program: &Program,
    alias: &str,
    jit: bool,
    expected: i32,
    panic: &str,
) -> kagari::Result<()> {
    let mut actor = program.actor();
    actor.call(program.bind::<(), ()>("check")?, ())?;
    let error = actor.call(program.bind::<(), ()>("fail")?, ()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic);
    assert_eq!(error.to_string(), format!("script panic: {panic}"));
    if alias == "graph" {
        for (function, message) in [
            ("bad_source", "graph vertex out of bounds"),
            ("bad_target", "graph vertex out of bounds"),
            ("empty_search", "graph vertex out of bounds"),
            ("bad_start", "graph vertex out of bounds"),
            ("bad_goal", "graph vertex out of bounds"),
            ("bad_length", "invalid graph heuristic"),
            ("bad_estimate", "invalid graph heuristic"),
            ("branch_overflow", "graph path cost overflow"),
            ("priority_overflow", "graph priority overflow"),
        ] {
            let error = actor
                .call(program.bind::<(), ()>(function)?, ())
                .unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic, "{function}");
            assert_eq!(
                error.to_string(),
                format!("script panic: {message}"),
                "{function}"
            );
        }
    }
    actor.collect_idle()?;
    assert_eq!(actor.call(program.bind::<(), i32>("probe")?, ())?, expected);
    assert_eq!(actor.jit_entries() > 0, jit);
    let stop = match alias {
        "graph" => "reconstruct",
        "spatial" => "fresh_generation",
        _ => return Ok(()),
    };
    let mut actor = program.actor_with_limits(RuntimeLimits {
        max_heap_bytes: 48 * 1024,
        ..Default::default()
    });
    if alias == "spatial" {
        actor.call(program.bind::<(), ()>("release")?, ())?;
        actor.collect_idle()?;
        actor.call(program.bind::<(), ()>("pressure")?, ())?;
    }
    let task = actor.submit(program.bind_async::<(), ()>("interrupt")?, ())?;
    let mut hits = 0;
    let status = actor.drive_observed(&mut |point| {
        let site = point.site(0).unwrap();
        if site.pc == 0 && site.function.declaration.name() == Some(stop) {
            hits += 1;
            task.cancel();
        }
    })?;
    assert_eq!(hits, 1);
    assert_eq!(status, DriveStatus::Idle);
    assert_eq!(
        task.outcome().unwrap().result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    actor.collect_idle()?;
    actor.call(
        program.bind::<(bool,), ()>("recover")?,
        (!EXECUTION_CANCELLATION,),
    )?;
    Ok(())
}

#[rstest]
#[case::linalg(
    "linalg",
    "bounds must be finite and ordered",
    "self.x * other.x + self.y * other.y + self.z * other.z",
    "self.x * other.x + self.y * other.y - self.z * other.z",
    42,
    12
)]
#[case::visual(
    "visual",
    "visual time must not be NaN",
    "Easing::QuadIn => t * t,",
    "Easing::QuadIn => t * t * t,",
    64,
    32
)]
#[case::graph(
    "graph",
    "graph path cost overflow",
    "self.sizes[self.find(vertex)]",
    "self.sizes[self.find(vertex)] + 1u64",
    3,
    4
)]
#[case::spatial(
    "spatial",
    "Noise offset must be in [0, 1]",
    "(bits >> 32) as u32",
    "bits as u32",
    624_004_986,
    260_392_440
)]
fn domain_dependency_delivery_and_publication(
    #[case] alias: &str,
    #[case] panic: &str,
    #[case] old: &str,
    #[case] new: &str,
    #[case] before: i32,
    #[case] after: i32,
) -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    let name = format!("kagari-{alias}");
    let package = base.join("../../library/packages").join(&name);
    let dependency = fs::read_to_string(package.join("src/lib.kgr"))?;
    assert_eq!(dependency.matches(old).count(), 1);
    let manifest = format!(
        "[package]\nname = 'consumer'\nversion = '0.1.0'\n[dependencies]\n\
        {alias} = {{ package = '{name}', path = 'dep', version = '0.1' }}\n"
    );
    let caller = fs::read_to_string(base.join(format!("tests/fixtures/domains/{alias}.kgr")))?;
    let sources = VirtualSources::new(
        [
            ("Kagari.toml".into(), Arc::from(manifest)),
            ("src/lib.kgr".into(), Arc::from(caller)),
            (
                "dep/Kagari.toml".into(),
                Arc::from(fs::read_to_string(package.join("Kagari.toml"))?),
            ),
            ("dep/src/lib.kgr".into(), Arc::from(dependency.as_str())),
        ],
        &cancel,
    )
    .unwrap()
    .with_source_id(&format!("tests/domains/{alias}"))
    .unwrap();
    let project = ProjectInputs::load(&sources, "", &Default::default(), &cancel).unwrap();
    let inputs = project.programs().values().next().unwrap();
    let modules = matches!(alias, "graph" | "spatial").then_some(StdModule::Collections);
    let builder = || Engine::builder().with_std_modules(modules);
    for (engine, jit) in [
        (builder().build()?, false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (builder().with_jit(JitMode::Eager).build()?, true),
    ] {
        let program = engine.compile_package(PackageInput::captured(inputs))?;
        check(&program, alias, jit, before, panic)?;
        let probe = program.bind::<(), i32>("probe")?;
        let mut live = program.actor();
        let mut fixed = program.fixed_actor();
        assert_eq!(live.call(probe, ())?, before);
        assert_eq!(fixed.call(probe, ())?, before);
        program.reload_files([("dep/src/lib.kgr", dependency.replace(old, new))])?;
        assert_eq!(live.call(probe, ())?, after);
        assert_eq!(fixed.call(probe, ())?, before);

        let files = engine.export_package(PackageInput::captured(inputs))?;
        let [root, companion] = files.as_slice() else {
            panic!("expected exactly two packages");
        };
        assert!(root.root && !companion.root);
        assert_ne!(root.id, companion.id);
        assert_eq!(ArtifactKind::detect(&root.bytes)?, ArtifactKind::Package);
        assert_eq!(
            ArtifactKind::detect(&companion.bytes)?,
            ArtifactKind::Package
        );
        let deps = [companion.bytes.as_slice()];
        let stripped = CompactArtifact::from_bytes_with_dependencies(&root.bytes, &deps, &cancel)?;
        assert!(stripped.source_package().is_none());
        assert!(matches!(
            engine.load_bytes(&root.bytes),
            Err(Error::Artifact(_))
        ));
        let loaded = engine.load(ArtifactInput::bytes(&root.bytes).with_dependencies(&deps))?;
        check(&loaded, alias, jit, before, panic)?;
    }
    Ok(())
}
