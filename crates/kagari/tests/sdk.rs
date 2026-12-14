//! Cross-boundary checks for the supported embedding surface.
#![cfg(feature = "source")]

use kagari::{Error, RuntimeErrorKind, advanced::CancellationToken, prelude::*};
#[cfg(feature = "stdlib")]
use kagari_source::declaration_tree;
use std::path::Path;
#[cfg(feature = "stdlib")]
use std::sync::{Arc, Mutex};

const ADD: &str = include_str!("fixtures/sdk/add.kgr");
const V1: &str = include_str!("fixtures/embedding/source-updates/direct-v1.kgr");
const V2: &str = include_str!("fixtures/embedding/source-updates/direct-v2.kgr");

#[test]
fn handles_are_reusable_within_one_installation() -> kagari::Result<()> {
    fn shared<T: Send + Sync>() {}

    fn send<T: Send>() {}
    shared::<Engine>();
    shared::<Program>();
    shared::<SharedProgram>();
    send::<Runtime>();
    let engine = Engine::builder().build()?;
    let program = engine.compile(ADD)?;
    let add = program.bind::<(i32, i32), i32>("add")?;
    let mut actor: kagari_runtime::compact::Runtime = program.actor();
    assert_eq!(actor.call(add, (1, 2))?, 3);
    assert_eq!(program.actor().call(add, (3, 4))?, 7);
    let loaded = engine.load_bytes(&engine.export_bytes(ADD)?)?;
    let mut foreign = loaded.actor();
    assert_eq!(
        foreign.call(add, (1, 2)).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    let propagated = || -> kagari::Result<i32> { Ok(loaded.actor().call(add, (1, 2))?) };
    assert!(
        matches!(propagated(),Err(Error::Execution(error)) if error.kind()==RuntimeErrorKind::InvalidHandle)
    );
    let dynamic = loaded.function("add")?;
    assert_eq!(dynamic.params(), &[ValType::I32, ValType::I32]);
    assert_eq!(dynamic.return_type(), &ValType::I32);
    assert!(matches!(
        foreign.call_dynamic(&dynamic, &[Value::I32(7), Value::I32(9)])?,
        Value::I32(16)
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        engine
            .compile_with_cancel(ADD, &cancelled)
            .is_err_and(|error| error.is_cancelled())
    );
    #[cfg(feature = "cancellation")]
    assert_eq!(
        actor
            .call_with_cancel(add, (1, 2), &cancelled)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Cancelled
    );
    assert_eq!(actor.call(add, (7, 9))?, 16);
    Ok(())
}

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
#[test]
fn sdk_jit_enters_native_code() -> kagari::Result<()> {
    let program = Engine::builder().with_jit().build()?.compile(ADD)?;
    let mut actor = program.actor();
    assert_eq!(
        actor.call(program.bind::<(i32, i32), i32>("add")?, (1, 2))?,
        3
    );
    assert!(actor.jit_entries() > 0);
    Ok(())
}

#[test]
fn only_successful_publication_replaces_the_replay_capture() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile(V1)?;
    let answer = program.function("answer")?;
    let mut detached = program.actor();
    let shared = program.into_shared();
    let mut actor = shared.actor();
    let bump = shared.bind::<(), i32>("bump")?;
    assert_eq!(actor.call(bump, ())?, 1);
    let bytes = engine.export_bytes(V1)?;
    let stale = shared.prepare_update(&bytes)?;
    let foreign = engine
        .load_bytes(&bytes)?
        .into_shared()
        .prepare_update(&bytes)?;
    assert!(matches!(
        shared.publish(foreign),
        Err(Error::UpdateConflict)
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        shared
            .publish_with_cancel(shared.prepare_update(&bytes)?, &cancelled)
            .is_err_and(|e| e.is_cancelled())
    );
    shared.clone().reload_source(V2)?;
    assert!(matches!(shared.publish(stale), Err(Error::UpdateConflict)));
    assert!(matches!(
        detached.call_dynamic(&answer, &[])?,
        Value::I32(1)
    ));
    assert!(matches!(actor.call_dynamic(&answer, &[])?, Value::I32(2)));
    assert_eq!(actor.call(bump, ())?, 2);
    assert_eq!(shared.actor().call(bump, ())?, 1);
    shared.reload_bytes(&bytes)?;
    assert!(matches!(actor.call_dynamic(&answer, &[])?, Value::I32(1)));
    assert!(matches!(
        shared.reload_source(V2),
        Err(Error::MissingCompilationContext)
    ));
    Ok(())
}

#[test]
fn package_edits_follow_the_winning_directory_and_revision() -> kagari::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk");
    let shared = Engine::builder()
        .build()?
        .compile_package(root.join("v1/Kagari.toml"))?
        .into_shared();
    let value = shared.bind::<(), i32>("value")?;
    let mut actor = shared.actor();
    assert_eq!(actor.call(value, ())?, 12);
    let a = "pub fn value() -> i32 { 3 }";
    let b = "pub fn value() -> i32 { 4 }";
    shared.reload_files([("src/a.kgr", a)])?;
    assert!(matches!(
        shared.reload_files([("src/a.kgr", b), ("./src/a.kgr", a)]),
        Err(Error::Preparation(_))
    ));
    assert!(matches!(
        shared.reload_files([
            ("src/a.kgr", b),
            ("src/b.kgr", "pub fn value() -> i32 { false }")
        ]),
        Err(Error::Preparation(_))
    ));
    shared.reload_files([("src/b.kgr", b)])?;
    assert_eq!(actor.call(value, ())?, 34);
    // Publication during acquisition must neither deadlock nor rebase this edit.
    let racing = std::iter::once_with(|| {
        shared.reload_files([("src/a.kgr", b)]).unwrap();
        ("src/b.kgr", a)
    });
    assert!(matches!(
        shared.reload_files(racing),
        Err(Error::UpdateConflict)
    ));
    assert_eq!(actor.call(value, ())?, 44);
    assert!(matches!(
        shared.reload_package_from(root.join("different/Kagari.toml")),
        Err(Error::Configuration(_))
    ));
    shared.reload_package()?;
    assert_eq!(actor.call(value, ())?, 12);
    shared.reload_package_from(root.join("v2/Kagari.toml"))?;
    assert_eq!(actor.call(value, ())?, 90);
    shared.reload_files([("src/a.kgr", a)])?;
    assert_eq!(actor.call(value, ())?, 30);
    shared.reload_package()?;
    assert_eq!(actor.call(value, ())?, 90);
    Ok(())
}

#[cfg(feature = "stdlib")]
#[test]
fn selection_controls_compilation_linking_and_replacement() -> kagari::Result<()> {
    const GCD: &str = include_str!("fixtures/sdk/gcd.kgr");
    const VEC: &str = include_str!("fixtures/sdk/vec.kgr");
    const EXPLICIT: &str = include_str!("fixtures/sdk/vec-explicit.kgr");
    const PRINT: &str = include_str!("fixtures/sdk/print.kgr");
    let math = Engine::builder()
        .with_std_modules([StdModule::Math])
        .build()?;
    let both = Engine::builder()
        .with_std_modules([StdModule::Math, StdModule::Collections])
        .build()?;
    let output = Path::new(env!("CARGO_TARGET_TMPDIR")).join("math-declarations");
    math.export_declarations(&output)?;
    let documents = declaration_tree::load(&output, true).unwrap();
    assert!(documents.iter().any(|doc| doc.module.path_eq(&["math"])));
    assert!(
        documents
            .iter()
            .all(|doc| doc.module.segment(0) != Some("collections"))
    );
    assert!(documents.iter().any(|doc| doc.module.path_eq(&["prelude"])
        && doc.text.contains("FloatMath")
        && !doc.text.contains("Vec")));
    for engine in [&math, &both] {
        let program = engine.compile(GCD)?;
        assert_eq!(
            program
                .actor()
                .call(program.bind::<(), u64>("gcd_test")?, ())?,
            4
        );
    }
    for source in [VEC, EXPLICIT] {
        assert!(matches!(math.compile(source), Err(Error::Preparation(_))));
        both.compile(source)?;
    }
    assert!(matches!(
        Engine::builder().with_output(|_, _| Ok(())).build(),
        Err(Error::Configuration(_))
    ));
    let output = Arc::new(Mutex::new(String::new()));
    for builder in [
        Engine::builder().with_stdlib(),
        Engine::builder().with_std_modules([
            StdModule::Json,
            StdModule::Io,
            StdModule::Math,
            StdModule::Collections,
            StdModule::Random,
            StdModule::Debug,
        ]),
    ] {
        let sink = output.clone();
        let full = builder
            .with_output(move |text, suffix| {
                let mut out = sink.lock().unwrap();
                out.push_str(text);
                out.push_str(suffix);
                Ok(())
            })
            .build()?;
        full.compile(VEC)?;
        let bytes = full.export_bytes(PRINT)?;
        let program = full.load_bytes(&bytes)?;
        program.actor().call(program.bind::<(), ()>("run")?, ())?;
        assert!(matches!(math.load_bytes(&bytes), Err(Error::Link(_))));
        let live = math.compile("pub fn run() {}")?.into_shared();
        let mut actor = live.actor();
        let run = live.bind::<(), ()>("run")?;
        assert!(matches!(live.reload_bytes(&bytes), Err(Error::Link(_))));
        actor.call(run, ())?;
    }
    assert_eq!(*output.lock().unwrap(), "from sdk\nfrom sdk\n");
    for groups in [
        [StdModule::Json, StdModule::Random],
        [StdModule::Random, StdModule::Json],
    ] {
        let engine = Engine::builder().with_std_modules(groups).build()?;
        let program = engine.compile(include_str!("fixtures/sdk/random.kgr"))?;
        assert_eq!(
            program
                .actor()
                .call(program.bind::<(), u64>("count")?, ())?,
            3
        );
    }
    Ok(())
}
