#![cfg(feature = "source")]

#[cfg(feature = "stdlib")]
use kagari::engine::source::compact::staged_standard;
use kagari::engine::{
    bundled_image::generate_compact,
    compact::staged_core_engine,
    source::compact::{CompactArtifactOptions, SourceUpdateError, export, prepare, staged_core},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::artifact::CompactArtifact;
use kagari_exec::updates::limits::UpdateError;
#[cfg(feature = "stdlib")]
use kagari_package::{modules::VirtualSources, project::ProjectInputs};
#[cfg(feature = "stdlib")]
use kagari_runtime::compact::{Engine, Limits};
use kagari_runtime::{
    compact::{DriveStatus, LinkError},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
#[cfg(feature = "stdlib")]
use kagari_source::source_database::SourceLayer;
#[cfg(feature = "stdlib")]
use kagari_stdlib::io;
#[cfg(feature = "stdlib")]
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

#[test]
fn staged_core_compiles_for_independent_source_free_engine() {
    let cancel = CancellationToken::default();
    let images = generate_compact(true, &cancel).unwrap();
    let [core] = images.as_slice() else {
        panic!("expected only the staged Core image");
    };
    let pair = (core.bytes.as_slice(), core.map.as_str());
    let bytes = {
        let (session, _) = staged_core(pair, None, &cancel).unwrap();
        let checked = session
            .compile_source(SourceFile::new(
                "memory://compact-source-export.kgr",
                include_str!("fixtures/compact-source-export.kgr"),
            ))
            .unwrap();
        let snapshot = session.prepare_session_snapshot(&cancel).unwrap();
        assert!(
            !snapshot
                .package_ids()
                .iter()
                .any(|id| id.as_str() == "kagari-std")
        );
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };

    let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let engine = staged_core_engine(pair, &cancel).unwrap();
    let program = engine.link(program, &cancel).unwrap();
    // The fixture traps if the actual Core String::len call does not return 2.
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<()>(),
        Some(())
    );
}

#[test]
fn compact_source_reload_preserves_old_async_body_and_relowers_its_current_target() {
    let cancel = CancellationToken::default();
    let images = generate_compact(true, &cancel).unwrap();
    let [core] = images.as_slice() else {
        panic!("expected only the staged Core image");
    };
    let (session, engine) = staged_core((&core.bytes, &core.map), None, &cancel).unwrap();
    let uri = "memory://compact-source-reload.kgr";
    let before = include_str!("fixtures/compact-source-reload-before.kgr");
    let after = include_str!("fixtures/compact-source-reload-after.kgr");
    let checked = session
        .compile_source(SourceFile::new(uri, before))
        .unwrap();
    let mut lowering = CompactArtifactOptions::default().lowering;
    lowering.cancel = cancel.clone();
    let shared = engine
        .link(prepare(&checked, &lowering).unwrap(), &cancel)
        .unwrap()
        .into_shared();
    let mut actor = shared.runtime(Default::default());
    let factory = shared.bind_async::<(), i32>("work").unwrap();
    let old = actor.submit(factory, (), &cancel).unwrap();
    assert!(old.outcome().is_none());

    let candidate = session
        .check_file_replacement(&checked, uri.into(), after.into(), &cancel)
        .unwrap();
    assert_eq!(
        session
            .source_snapshot()
            .module(checked.module_identity())
            .unwrap()
            .text(),
        before
    );
    let ordinary = prepare(&candidate, &lowering).unwrap();
    let rejected = shared.prepare_update_with::<LinkError>(&cancel, |_, _| Ok(ordinary));
    assert!(
        matches!(rejected, Err(LinkError::RetainedDemand(UpdateError::MissingTarget(ref id)))
        if id.declaration.name() == Some("retained")),
        "an ordinary build must omit the old application"
    );

    let mut cancelled = lowering.clone();
    cancelled.cancel = CancellationToken::default();
    cancelled.cancel.cancel();
    assert!(matches!(
        session.prepare_update(&shared, &candidate, &cancelled),
        Err(SourceUpdateError::Link(LinkError::Cancelled))
    ));
    let update = session
        .prepare_update(&shared, &candidate, &lowering)
        .unwrap();
    assert!(old.outcome().is_none());

    // The outer preparation must keep the exact base it had before this publication.
    let original = prepare(&checked, &lowering).unwrap();
    let stale = shared
        .prepare_update_with::<LinkError>(&cancel, |_, _| {
            shared.publish(update).unwrap();
            Ok(original)
        })
        .unwrap();
    assert_eq!(
        shared.publish(stale).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );

    let fresh = actor.submit(factory, (), &cancel).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(old.outcome().unwrap().result().unwrap(), 42);
    assert_eq!(fresh.outcome().unwrap().result().unwrap(), 100);
}

#[cfg(feature = "stdlib")]
#[test]
fn staged_sdk_composition_links_file_project_and_exact_memory_entry() {
    let cancel = CancellationToken::default();
    let images = generate_compact(false, &cancel).unwrap();
    let [core, standard] = images.as_slice() else {
        panic!("expected Core and Std images");
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = root.join("tests/fixtures/compact-entry-composition.kgr");
    let text = fs::read_to_string(&path).unwrap();
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&messages);
    let output = io::bindings(move |text, suffix| {
        sink.lock().unwrap().push((text.to_owned(), suffix));
        Ok(())
    });
    let (source, engine): (_, Engine) = staged_standard(
        (&core.bytes, &core.map),
        (&standard.bytes, &standard.map),
        output,
        root.to_str(),
        &cancel,
    )
    .unwrap();
    drop(images);
    let mut options = CompactArtifactOptions::default();
    options.lowering.cancel = cancel.clone();

    let file = source
        .analyze_source(SourceFile::new(path.to_str().unwrap(), &text), &cancel)
        .unwrap()
        .check(&cancel)
        .unwrap();
    assert!(file.package_inputs().is_none());
    let file = prepare(&file, &options.lowering).unwrap();

    let tree = VirtualSources::new(
        [
            (
                "Kagari.toml".into(),
                Arc::from("[package]\nname = 'composition'\nversion = '1.0.0'\n"),
            ),
            ("src/lib.kgr".into(), Arc::from(text.as_str())),
        ],
        &cancel,
    )
    .unwrap()
    .with_source_id("tests/compact-composition")
    .unwrap();
    let project = ProjectInputs::load(&tree, "", &Default::default(), &cancel).unwrap();
    let inputs = project.programs().values().next().unwrap();
    let checked = source.compile_package(inputs, &cancel).unwrap();
    assert_eq!(
        checked.package_inputs().unwrap().fingerprint(),
        inputs.fingerprint()
    );
    let fingerprint = source.package_fingerprint(inputs, &cancel).unwrap();
    assert_eq!(checked.package_fingerprint(), Some(fingerprint.as_str()));
    let project = prepare(&checked, &options.lowering).unwrap();
    drop(checked);

    let browser = source.new_session();
    let uri = "memory://main.kgr";
    let root = browser
        .set_source(uri, text.clone(), SourceLayer::Base)
        .unwrap();
    let snapshot = browser.prepare_session_snapshot(&cancel).unwrap();
    browser
        .set_source(uri, String::new(), SourceLayer::Overlay)
        .unwrap();
    let checked = browser.compile_snapshot(snapshot, root, &cancel).unwrap();
    assert!(checked.package_fingerprint().is_none());
    let memory = prepare(&checked, &options.lowering).unwrap();
    options.retain_source = true;
    let bytes = export(&checked, options)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop((source, browser, checked));

    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let package = artifact.source_package().unwrap();
    let document = package
        .documents
        .iter()
        .find(|document| document.uri == uri)
        .unwrap();
    assert_eq!(document.text, text);
    assert_eq!(
        package.executable_fingerprint,
        artifact.executable_fingerprint()
    );
    assert!(messages.lock().unwrap().is_empty());

    for seal in [file, project] {
        let program = engine.link(seal, &cancel).unwrap();
        let mut runtime = program.runtime(Limits::default());
        assert_eq!(
            runtime.run_entry(&cancel).unwrap().scalar::<i32>(),
            Some(42)
        );
    }
    let program = engine.link(memory, &cancel).unwrap();
    let mut runtime = program.runtime(Limits::default());
    let entry = runtime.start_entry(&cancel).unwrap();
    assert!(entry.outcome().is_none());
    assert_eq!(runtime.drive_bounded(64).unwrap(), DriveStatus::Idle);
    assert_eq!(
        entry.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(42)
    );
    assert_eq!(
        *messages.lock().unwrap(),
        vec![("compact entry".to_owned(), "\n"); 3]
    );
}
