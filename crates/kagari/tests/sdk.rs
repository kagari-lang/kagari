//! Cross-boundary checks for the supported embedding surface.
#![cfg(feature = "source")]

#[path = "support/patch.rs"]
mod patch;

#[cfg(all(feature = "std-log", feature = "stdlib"))]
use kagari::log;
use kagari::{
    ArtifactKind, Error, PackageBytes, RuntimeErrorKind,
    advanced::{CancellationToken, LinkError, PreparedUpdate},
    prelude::*,
};
use kagari_base::observe;
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    patch::Patch,
    wire::CompactCodecError,
};
use kagari_runtime::host::{HostField, HostType};
#[cfg(feature = "stdlib")]
use kagari_source::declaration_tree;
use kagari_source::identity::{FileId, FileSpan, Revision};
#[cfg(feature = "stdlib")]
use std::sync::{Arc, Mutex};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use std::time::{Duration, Instant};
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Barrier,
    thread,
};

const ADD: &str = include_str!("fixtures/sdk/add.kgr");
const V1: &str = include_str!("fixtures/embedding/source-updates/direct-v1.kgr");
const V2: &str = include_str!("fixtures/embedding/source-updates/direct-v2.kgr");

fn stage(
    program: &Program,
    bytes: &[u8],
    name: &str,
    cancel: &CancellationToken,
) -> kagari::Result<PreparedUpdate> {
    let artifact = CompactArtifact::from_bytes(bytes, cancel)?;
    let code = artifact.program().program();
    let index = code
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some(name))
        .unwrap();
    let (patch, owners) = patch::replacement(code, index, cancel);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), cancel)
        .unwrap();
    program.prepare_patch(&bytes, &owners, cancel)
}

#[test]
fn handles_are_reusable_within_one_installation() -> kagari::Result<()> {
    fn shared<T: Send + Sync>() {}

    fn send<T: Send>() {}
    shared::<Engine>();
    shared::<Program>();
    send::<Runtime>();
    let engine = Engine::builder().build()?;
    let program = engine.compile(ADD)?;
    assert!(matches!(
        engine.export_app_bytes(ADD),
        Err(Error::Artifact(_))
    ));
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
    let propagated = || -> kagari::Result<i32> { Ok(loaded.fixed_actor().call(add, (1, 2))?) };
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
    let program = Engine::builder().with_tiered_jit().build()?.compile(ADD)?;
    let mut actor = program.actor();
    let add = program.bind::<(i32, i32), i32>("add")?;
    assert_eq!(actor.call(add, (1, 2))?, 3);
    assert_eq!(actor.jit_entries(), 0);
    let start = Instant::now();
    while actor.jit_entries() == 0 {
        assert_eq!(actor.call(add, (2, 3))?, 5);
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::yield_now();
    }
    Ok(())
}

#[test]
fn static_compound_update_reads_after_rhs_and_keeps_its_effects_on_failure() -> kagari::Result<()> {
    let source = include_str!("fixtures/sdk/static-update.kgr");
    let engine = Engine::builder().build()?;
    let check = |program: Program, native: bool| -> kagari::Result<()> {
        let update = program.bind::<(i32,), i32>("update")?;
        let trace = program.bind::<(), i32>("trace")?;
        let total = program.bind::<(), i32>("total")?;
        let mut actor = program.actor();
        assert_eq!(actor.call(update, (1,))?, 12);
        assert_eq!(actor.jit_entries() > 0, native);
        assert_eq!(actor.call(trace, ())?, 12);
        actor.start_backend_observation();
        let error = actor.call(update, (0,)).unwrap_err();
        let counts = actor.take_backend_observation().unwrap();
        // BackendCounts counts Runtime entries. The JIT transfers to rhs
        // privately, while the interpreter admits both frames through Runtime.
        let expected = if native { (1, 0) } else { (0, 2) };
        assert_eq!((counts.jit, counts.interpreted), expected);
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        assert_eq!(actor.call(total, ())?, 10);
        assert_eq!(actor.call(trace, ())?, 122);

        let update_pair = program.bind::<(bool,), i32>("update_pair")?;
        let sibling = program.bind::<(), i32>("sibling")?;
        for (compound, expected) in [(true, 12), (false, 2)] {
            actor.start_backend_observation();
            let first = actor.call(update_pair, (compound,))?;
            let route = actor.take_backend_observation().unwrap();
            assert_eq!(route.jit > 0, native);
            assert_eq!(route.interpreted > 0, !native);
            assert_eq!((first, actor.call(sibling, ())?), (expected, 30));
        }
        Ok(())
    };
    check(engine.compile(source)?, false)?;
    let bytes = engine.export_bytes(source)?;
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    let engine = Engine::builder().with_jit().build()?;
    check(
        engine.load_bytes(&bytes)?,
        cfg!(all(feature = "jit", not(target_family = "wasm"))),
    )
}

#[test]
fn script_overflow_is_fixed_by_the_producer_and_survives_replay() -> kagari::Result<()> {
    let source = include_str!("fixtures/sdk/overflow.kgr");
    let checked = Engine::builder().build()?;
    let wrapping = Engine::builder().with_overflow_checks(false).build()?;
    let checked_bytes = checked.export_bytes(source)?;
    let wrapped_app = wrapping.export_app_bytes(source)?;
    let loaded = wrapping.load_bytes(&checked_bytes)?;
    assert!(loaded.overflow_checks());
    let mut actor = loaded.actor();
    let magnitude = loaded.bind::<(i32,), i32>("magnitude")?;
    assert_eq!(actor.call(magnitude, (-42,))?, 42);
    let error = actor.call(magnitude, (i32::MIN,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer overflow");
    let limit = loaded.bind::<(i32, i32, i32), i32>("limit")?;
    assert_eq!(actor.call(limit, (-5, -3, 1))?, -3);
    let error = actor.call(limit, (1, 2, 0)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert!(error.to_string().contains("min <= max"), "{error}");
    let float_limit = loaded.bind::<(f64, f64, f64), f64>("float_limit")?;
    let error = actor.call(float_limit, (1.0, 0.0, f64::NAN)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let error = actor
        .call(loaded.bind::<(), i32>("deposit")?, ())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer overflow");
    assert_eq!(
        actor.call(loaded.bind::<(), i32>("inspect")?, ())?,
        i32::MAX
    );
    assert!(actor.call(loaded.bind::<(i32,), bool>("methods")?, (i32::MAX,))?);

    let error = actor
        .call(loaded.bind::<(), i32>("reduce")?, ())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer overflow");
    // The failed addition consumed 1. It did not prefetch the last item.
    assert_eq!(actor.call(loaded.bind::<(), i32>("remaining")?, ())?, 42);

    let app = checked.load_bytes(&wrapped_app)?;
    assert!(!app.overflow_checks());
    let mut actor = app.actor();
    assert_eq!(
        actor
            .run_entry(&CancellationToken::default())?
            .scalar::<i32>(),
        Some(i32::MIN)
    );
    assert_eq!(actor.call(app.bind::<(), i32>("inspect")?, ())?, i32::MIN);
    assert!(actor.call(app.bind::<(i32,), bool>("methods")?, (i32::MAX,))?);
    assert_eq!(
        actor.call(app.bind::<(i32,), i32>("magnitude")?, (i32::MIN,))?,
        i32::MIN
    );
    let bounds = actor
        .call(app.bind::<(i32,), i32>("read")?, (i32::MAX,))
        .unwrap_err();
    assert_eq!(bounds.to_string(), "array index out of bounds");
    assert_eq!(
        actor.call(app.bind::<(), i32>("reduce")?, ())?,
        i32::MIN + 42
    );
    assert_eq!(actor.call(app.bind::<(), i32>("remaining")?, ())?, 0);
    let advance = app.bind::<(u64,), u64>("advance")?;
    assert_eq!(actor.call(advance, (u64::MAX - 1,))?, u64::MAX);
    let exhausted = actor.call(advance, (u64::MAX,)).unwrap_err();
    assert_eq!(exhausted.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(exhausted.to_string(), "integer overflow");

    let shared = wrapping.compile(ADD)?;
    let add = shared.bind::<(i32, i32), i32>("add")?;
    let mut actor = shared.actor();
    // Patches carry the exact predecessor and inherit its arithmetic policy.
    let foreign = checked.compile(ADD)?;
    let cancel = CancellationToken::default();
    let bytes = Patch::default()
        .encode(foreign.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    assert!(matches!(
        shared.prepare_patch(&bytes, &Default::default(), &cancel),
        Err(Error::Artifact(error)) if matches!(*error,CompactArtifactError::Codec(CompactCodecError::Predecessor))
    ));
    assert!(!shared.overflow_checks());
    shared.reload_source(ADD)?;
    assert_eq!(actor.call(add, (i32::MAX, 1))?, i32::MIN);
    Ok(())
}

#[test]
fn trait_scope_edits_match_fresh_selection_and_preserve_failed_replay() -> kagari::Result<()> {
    let source = include_str!("fixtures/sdk/trait-scope.kgr");
    let factory = "use crate::types::Factory;";
    let other = "use crate::types::Other;";
    let engine = Engine::builder().build()?;
    let shared = engine.compile(source)?;
    let run = shared.bind::<(), i32>("run")?;
    let mut actor = shared.actor();
    let predecessor = shared.patch_predecessor().unwrap();
    assert_eq!(actor.call(run, ())?, 100);

    for (edit, ambiguous) in [(format!("{factory} {other}"), true), (String::new(), false)] {
        let candidate = source.replace(factory, &edit);
        let fresh = engine
            .compile(&candidate)
            .err()
            .expect("invalid trait scope");
        let rejected = shared.reload_source(&candidate).unwrap_err();
        let diagnostics = fresh.diagnostics().unwrap().records();
        assert!(!diagnostics.is_empty());
        if ambiguous {
            assert_eq!(diagnostics[0].code, "E0112");
        }
        assert_eq!(
            rejected
                .diagnostics()
                .unwrap()
                .records()
                .iter()
                .map(|d| &d.code)
                .collect::<Vec<_>>(),
            diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
        assert_eq!(shared.patch_predecessor(), Some(predecessor));
        assert_eq!(actor.call(run, ())?, 100);
    }

    let candidate = source.replace(factory, other);
    let fresh = engine.compile(&candidate)?;
    assert_eq!(fresh.actor().call(fresh.bind::<(), i32>("run")?, ())?, 1);
    shared.reload_source(&candidate)?;
    assert_eq!(actor.call(run, ())?, 1);

    // A newly exported closed alias can be the sole edge to its owner.
    let previous = shared.patch_predecessor();
    shared.reload_source(&format!("{candidate}\npub use crate::hidden::Alias;"))?;
    assert_ne!(shared.patch_predecessor(), previous);
    assert_eq!(actor.call(run, ())?, 1);
    Ok(())
}

#[test]
fn only_successful_publication_replaces_the_replay_capture() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile(V1)?;
    let answer = program.function("answer")?;
    let mut fixed_v1 = program.fixed_actor();
    let mut actor = program.actor();
    let bump = program.bind::<(), i32>("bump")?;
    assert!(matches!(
        program.reload_changed(),
        Err(Error::Configuration(_))
    ));
    assert_eq!(actor.call(bump, ())?, 1);
    let bytes = engine.export_bytes(V1)?;
    let cancel = CancellationToken::default();
    let stale = stage(&program, &bytes, "answer", &cancel)?;
    let foreign = stage(&engine.load_bytes(&bytes)?, &bytes, "answer", &cancel)?;
    assert!(matches!(
        program.publish(foreign),
        Err(Error::UpdateConflict)
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        program
            .publish_with_cancel(stage(&program, &bytes, "answer", &cancel)?, &cancelled)
            .is_err_and(|e| e.is_cancelled() && e.diagnostics().is_none())
    );
    program
        .clone()
        .reload_source(&format!("{V2}\npub fn later() -> i32 {{ 42 }}"))?;
    let later = program.bind::<(), i32>("later")?;
    assert_eq!(
        fixed_v1.call(later, ()).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    assert_eq!(actor.call(later, ())?, 42);
    assert!(matches!(program.publish(stale), Err(Error::UpdateConflict)));
    assert!(matches!(
        fixed_v1.call_dynamic(&answer, &[])?,
        Value::I32(1)
    ));
    assert!(matches!(actor.call_dynamic(&answer, &[])?, Value::I32(2)));
    assert_eq!(actor.call(bump, ())?, 2);
    let mut late = program.actor();
    assert_eq!(late.call(later, ())?, 42);
    assert_eq!(late.call(bump, ())?, 1);
    let mut fixed_v2 = program.fixed_actor();
    let left = stage(&program, &bytes, "answer", &cancel)?;
    let right = stage(&program, &bytes, "answer", &cancel)?;
    let other = program.clone();
    let start = Barrier::new(2);
    let results = thread::scope(|scope| {
        let task = scope.spawn(|| {
            start.wait();
            other.publish(left)
        });
        start.wait();
        let result = program.publish(right);
        (task.join().unwrap(), result)
    });
    assert!(matches!(
        results,
        (Ok(()), Err(Error::UpdateConflict)) | (Err(Error::UpdateConflict), Ok(()))
    ));
    for handle in [&program, &other] {
        assert!(matches!(
            handle.reload_source(V2),
            Err(Error::MissingCompilationContext)
        ));
    }
    // Drop both publishers while the live actor has yet to adopt the winning patch.
    drop(other);
    drop(program);
    assert!(matches!(actor.call_dynamic(&answer, &[])?, Value::I32(1)));
    assert_eq!(actor.call(bump, ())?, 3);
    assert!(matches!(
        fixed_v2.call_dynamic(&answer, &[])?,
        Value::I32(2)
    ));
    Ok(())
}

#[cfg(feature = "stdlib")]
#[test]
fn reload_resolves_first_uses_against_the_installed_providers() -> kagari::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk/first-use");
    let shared = Engine::builder()
        .with_stdlib()
        .build()?
        .compile_package(root.join("Kagari.toml"))?;
    let value = shared.bind::<(i32,), i32>("value")?;
    let mut actor = shared.actor();
    assert_eq!(actor.call(value, (-3,))?, -3);
    // Neither module used the numeric provider. Its first public Native
    // member also exports a reference back to the importer's binding.
    let native = "pub fn accel(n: i32) -> i32 { n.min(10) }";
    let ordinary = "pub fn accel(n: i32) -> i32 { n.abs() }";
    let optional = "pub fn accel(n: i32) -> i32 { n.checked_abs().unwrap_or(7) }";
    for (edit, arg, expected) in [
        (native, 12, 22),
        (ordinary, -3, 0),
        (optional, i32::MIN, i32::MIN + 7),
    ] {
        shared.reload_files([("src/rules.kgr", edit)])?;
        assert_eq!(actor.call(value, (arg,))?, expected);
    }
    let rejected = shared
        .reload_files([("src/rules.kgr", "pub fn accel(n: i32) -> i32 { false }")])
        .unwrap_err();
    assert_eq!(rejected.diagnostics().unwrap().records()[0].code, "E0229");
    assert_eq!(actor.call(value, (i32::MIN,))?, i32::MIN + 7);
    shared.reload_package()?;
    assert_eq!(actor.call(value, (12,))?, 12);
    shared.reload_files([("src/rules.kgr", native)])?;
    assert_eq!(actor.call(value, (12,))?, 22);
    Ok(())
}

#[test]
fn package_edits_follow_the_winning_directory_and_revision() -> kagari::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk");
    let shared = Engine::builder()
        .build()?
        .compile_package(root.join("v1/Kagari.toml"))?;
    let value = shared.bind::<(), i32>("value")?;
    let mut actor = shared.actor();
    assert_eq!(actor.call(value, ())?, 12);
    // The tens digit calls the imported function saved during static
    // initialization. The units digit uses an ordinary direct call.
    let a = "pub fn value() -> i32 { 3 }";
    let b = "pub fn value() -> i32 { 4 }";
    shared.reload_files([("src/a.kgr", a)])?;
    let duplicate = shared
        .reload_files([("src/a.kgr", b), ("./src/a.kgr", a)])
        .unwrap_err();
    assert!(matches!(duplicate, Error::Preparation(_)));
    assert!(duplicate.diagnostics().is_none());
    let invalid = "pub fn value() -> i32 { false }";
    let rejected = shared
        .reload_files([("src/a.kgr", b), ("src/b.kgr", invalid)])
        .unwrap_err();
    assert!(matches!(rejected, Error::Preparation(_)));
    assert_eq!(actor.call(value, ())?, 32);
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
    let broken = shared
        .reload_package_from(root.join("broken/Kagari.toml"))
        .unwrap_err();
    assert!(matches!(broken, Error::Preparation(_)));
    assert_eq!(actor.call(value, ())?, 90);
    shared.reload_files([("src/a.kgr", a)])?;
    // A failed staged switch leaves the v2 disk comparison point intact.
    assert!(!shared.reload_changed()?);
    assert_eq!(actor.call(value, ())?, 30);
    shared.reload_package()?;
    assert_eq!(actor.call(value, ())?, 90);
    drop(actor);
    drop(shared);

    // Both failed candidates remain inspectable after publication and teardown.
    let report = rejected.diagnostics().expect("candidate type error");
    let [diagnostic] = report.records() else {
        panic!("expected one type error, got {report:?}");
    };
    assert_eq!(diagnostic.code, "E0229");
    let span = diagnostic.span.unwrap();
    let source = report.source(span).unwrap();
    assert!(Path::new(source.name()).ends_with("src/b.kgr"));
    assert_eq!(source.origin_id(), span.file);
    assert_eq!(source.revision(), span.revision);
    assert_eq!(source.text(), invalid);
    assert_eq!(report.excerpt(span), Some("false"));
    let [primary, secondary] = diagnostic.labels.as_slice() else {
        panic!("{diagnostic:?}")
    };
    assert_eq!(primary.span, span);
    assert_eq!(report.excerpt(secondary.span), Some("i32"));
    for unavailable in [
        FileSpan {
            file: FileId::fresh(),
            ..span
        },
        FileSpan {
            revision: Revision(span.revision.0 + 1),
            ..span
        },
    ] {
        assert!(report.source(unavailable).is_none());
        assert!(report.excerpt(unavailable).is_none());
    }

    let report = broken.diagnostics().expect("package parse errors");
    assert_eq!(report.records().len(), 2);
    for (record, (code, text)) in report
        .records()
        .iter()
        .zip([("E0012", ";"), ("E0058", "first")])
    {
        assert_eq!(record.code, code);
        let span = record.span.unwrap();
        let source = report.source(span).unwrap();
        assert!(Path::new(source.name()).ends_with("broken/src/lib.kgr"));
        assert_eq!(
            source.text(),
            include_str!("fixtures/sdk/broken/src/lib.kgr")
        );
        assert_eq!(report.excerpt(span), Some(text));
    }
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
    let publication = declaration_tree::profile::capture(&output, true).unwrap();
    assert!(publication.documents.is_empty());
    assert_eq!(publication.modules.unwrap(), ["math"]);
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
    for (kind, builder) in [
        (ArtifactKind::Package, Engine::builder().with_stdlib()),
        (
            ArtifactKind::Application,
            Engine::builder().with_std_modules([
                StdModule::Json,
                StdModule::Io,
                StdModule::Math,
                StdModule::Collections,
                StdModule::Random,
                StdModule::Debug,
            ]),
        ),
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
        if kind == ArtifactKind::Package {
            // Json also requests Vec<JsonValue> when admitted. That specialization
            // must not leak into a consumer that only uses Vec<i32>.
            let vec = both.load_bytes(&full.export_bytes(VEC)?)?;
            assert_eq!(vec.actor().call(vec.bind::<(), u64>("len")?, ())?, 0);
            let core = Engine::builder().build()?;
            let one = full.export_bytes(ADD)?;
            let minimal = core.export_bytes(ADD)?;
            assert!(
                one == minimal,
                "unused Std changed package ({} vs {} bytes)",
                one.len(),
                minimal.len()
            );
            let program = core.load_bytes(&one)?;
            assert_eq!(
                program
                    .actor()
                    .call(program.bind::<(i32, i32), i32>("add")?, (3, 4))?,
                7
            );
        } else {
            full.compile(VEC)?;
        }
        let bytes = if kind == ArtifactKind::Package {
            full.export_bytes(PRINT)?
        } else {
            full.export_app_bytes(PRINT)?
        };
        assert_eq!(ArtifactKind::detect(&bytes)?, kind);
        let program = full.load_bytes(&bytes)?;
        program.actor().call(program.bind::<(), ()>("run")?, ())?;
        assert!(matches!(math.load_bytes(&bytes), Err(Error::Link(_))));
        let live = math.compile("pub fn run() {}")?;
        let mut actor = live.actor();
        let run = live.bind::<(), ()>("run")?;
        assert!(matches!(
            stage(&live, &bytes, "run", &CancellationToken::default()),
            Err(Error::Artifact(_))
        ));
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

fn project_copy(name: &str) -> kagari::Result<PathBuf> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk/graph");
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    for owner in ["", "combat", "loot", "rules"] {
        let dest = project.join(owner);
        fs::create_dir_all(dest.join("src"))?;
        for name in ["Kagari.toml", "src/lib.kgr"] {
            fs::copy(source.join(owner).join(name), dest.join(name))?;
        }
    }
    Ok(project)
}

#[test]
fn cached_package_across_processes() -> kagari::Result<()> {
    const CHILD: &str = "KAGARI_TEST_CHILD_CACHE_ID";
    let child = env::var(CHILD).ok().and_then(|id| id.parse::<u64>().ok());
    let id = child.unwrap_or_else(|| fastrand::u64(..));
    let name = format!("sdk-hit-{id}");
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join(&name);
    let cache = project.join("store");
    let engine = Engine::builder().with_compile_cache_dir(&cache).build()?;
    if child.is_some() {
        let recording = observe::start().unwrap();
        let warm = engine.compile_package(&project)?;
        assert!(!warm.reload_changed()?);
        drop(recording);
        let score = warm.bind::<(), i32>("score")?;
        let forced = Engine::builder().build()?.compile_package(&project)?;
        let expected = forced.actor().call(forced.bind::<(), i32>("score")?, ())?;
        let mut actor = warm.actor();
        assert_eq!(actor.call(score, ())?, expected);
        let combat = "combat/src/lib.kgr";
        warm.reload_files([(
            combat,
            fs::read_to_string(project.join(combat))?.replace("19", "20"),
        )])?;
        assert_eq!(actor.call(score, ())?, expected + 1);
        return Ok(());
    }
    project_copy(&name)?;
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        engine.compile_package_with_cancel(&project, &stopped),
        Err(Error::Cancelled)
    ));
    assert!(!cache.exists());
    let cold = engine.compile_package(project.join("Kagari.toml"))?;
    assert!(cold.overflow_checks());
    let trace = |filename| -> kagari::Result<String> {
        let metrics = project.join(filename);
        assert!(
            Command::new(env::current_exe()?)
                .args(["--exact", thread::current().name().unwrap()])
                .env(CHILD, id.to_string())
                .env("KAGARI_OBSERVE", &metrics)
                .status()?
                .success()
        );
        Ok(fs::read_to_string(metrics)?)
    };
    let expect_exact = |filename| -> kagari::Result<()> {
        let hit = trace(filename)?;
        for stage in ["hir.lower", "sema.program", "driver.emit", "session.encode"] {
            assert!(
                !hit.contains(stage),
                "unexpected {stage} during startup or unchanged poll: {hit}"
            );
        }
        Ok(())
    };
    expect_exact("exact.csv")?;
    // An explicit reload of the same package must preserve the earlier
    // checked-body history for the following partial build.
    cold.reload_package()?;
    let file = project.join("loot/src/lib.kgr");
    fs::write(&file, fs::read_to_string(&file)?.replace("21", "24"))?;
    let partial = trace("leaf.csv")?;
    let count = |metric| {
        partial
            .lines()
            .find_map(|line| line.strip_prefix(metric))
            .unwrap()
            .split(',')
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    assert!(count("session.body_hits,") > 0);
    assert!(count("session.checked,") > 0);

    // The live override affects both clients but must stay out of the store.
    let live = engine.compile_package(&project)?;
    let score = live.bind::<(), i32>("score")?;
    let mut actor = live.actor();
    assert_eq!(actor.call(score, ())?, 45);
    live.reload_files([(
        "rules/src/lib.kgr",
        include_str!("fixtures/sdk/rules-v2.kgr"),
    )])?;
    let edited = live.patch_predecessor();
    assert!(!live.reload_changed()?);
    assert_eq!(live.patch_predecessor(), edited);
    assert_eq!(actor.call(score, ())?, 47);
    expect_exact("overlay.csv")?;

    // Change only the disk contents. A successful poll replaces the override
    // and leaves a complete delivery for a process with no replay history.
    let before = fs::metadata(&file)?;
    fs::write(&file, fs::read_to_string(&file)?.replace("24", "25"))?;
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(before.modified()?)?;
    let after = fs::metadata(&file)?;
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified()?, before.modified()?);
    assert!(matches!(
        live.reload_changed_with_cancel(&stopped),
        Err(Error::Cancelled)
    ));
    assert_eq!(live.patch_predecessor(), edited);
    assert!(live.reload_changed()?);
    assert_eq!(actor.call(score, ())?, 46);
    assert!(!live.reload_changed()?);
    expect_exact("refreshed.csv")?;

    let wrapping = Engine::builder()
        .with_compile_cache_dir(&cache)
        .with_overflow_checks(false)
        .build()?
        .compile_package(&project)?;
    assert!(!wrapping.overflow_checks());
    fs::remove_dir_all(project)?;
    Ok(())
}

#[test]
fn cached_package_restart_after_impl_reordering_uses_authored_identities() -> kagari::Result<()> {
    let project = project_copy(&format!("sdk-order-{}", fastrand::u64(..)))?;
    let file = project.join("combat/src/lib.kgr");
    let text = include_str!("fixtures/sdk/derive-incremental.kgr");
    fs::write(&file, text)?;
    let cached = Engine::builder().with_compile_cache().build()?;
    let live = cached.compile_package(&project)?;
    let start = text.find("impl Policy for Mode").unwrap();
    let end = text[start..].find('}').unwrap() + start + 1;
    let moved = &text[start..end];
    let mut reordered = text.replace(moved, "");
    reordered.insert_str(text.find("impl PartialEq").unwrap(), moved);
    fs::write(file, reordered)?;
    assert!(live.reload_changed()?);
    let restarted = cached.compile_package(&project)?;
    let fresh = Engine::builder().build()?.compile_package(&project)?;
    assert!(fresh.patch_predecessor().is_some());
    assert_eq!(restarted.patch_predecessor(), fresh.patch_predecessor());
    fs::remove_dir_all(project)?;
    Ok(())
}

#[test]
fn cached_package_first_edits_use_the_installed_graph_after_cache_removal() -> kagari::Result<()> {
    let project = project_copy(&format!("sdk-replay-{}", fastrand::u64(..)))?;
    let cache = project.join("custom-cache");
    let engine = || Engine::builder().with_compile_cache_dir(&cache).build();
    let manifest = project.join("Kagari.toml");
    let initial = engine()?.compile_package(&manifest)?;
    assert_eq!(
        initial
            .actor()
            .call(initial.bind::<(), i32>("score")?, ())?,
        42
    );
    drop(initial);

    let memory = engine()?.compile_package(&project)?;
    let disk = engine()?.compile_package(&manifest)?;
    let score = memory.bind::<(), i32>("score")?;
    let disk_score = disk.bind::<(), i32>("score")?;
    let mut actor = memory.actor();
    let mut disk_actor = disk.actor();
    assert_eq!(actor.call(score, ())?, 42);
    assert_eq!(disk_actor.call(disk_score, ())?, 42);
    assert!(!project.join("target").exists());
    fs::remove_dir_all(cache)?;

    // The dependency has changed on disk before either program's first edit.
    // An in-memory replacement must still see the startup version of rules.
    fs::write(
        project.join("rules/src/lib.kgr"),
        include_bytes!("fixtures/sdk/rules-v2.kgr"),
    )?;
    let loot = "loot/src/lib.kgr";
    let original = fs::read_to_string(project.join(loot))?;
    memory.reload_files([(loot, original.replace("21", "24"))])?;
    assert_eq!(actor.call(score, ())?, 45);

    // A package reload must publish the change to both clients.
    disk.reload_package()?;
    assert_eq!(disk_actor.call(disk_score, ())?, 44);
    assert_eq!(actor.call(score, ())?, 45);
    fs::remove_dir_all(project)?;
    Ok(())
}

#[test]
fn cached_package_rebinds_callbacks_and_rechecks_changed_signatures() -> kagari::Result<()> {
    let project =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sdk-provider-{}", fastrand::u64(..)));
    fs::create_dir_all(project.join("src"))?;
    fs::write(
        project.join("Kagari.toml"),
        include_bytes!("fixtures/sdk/v1/Kagari.toml"),
    )?;
    fs::write(
        project.join("src/lib.kgr"),
        include_bytes!("fixtures/sdk/app-provider.kgr"),
    )?;
    let run = |builder: EngineBuilder, points: i32| -> kagari::Result<()> {
        let program = builder
            .module("game", |module| module.func("points", move || points))?
            .build()?
            .compile_package(&project)?;
        let result = program.actor().run_entry(&CancellationToken::default())?;
        assert_eq!(result.scalar::<i32>(), Some(points));
        Ok(())
    };
    run(Engine::builder(), 10)?;
    assert!(!project.join("target").exists());
    run(Engine::builder().with_compile_cache(), 17)?;
    assert!(project.join("target/kagari").is_dir());
    run(Engine::builder().with_compile_cache(), 23)?;

    let incompatible = Engine::builder()
        .with_compile_cache()
        .module("game", |module| module.func("points", || false))?
        .build()?;
    let Err(error) = incompatible.compile_package(&project) else {
        panic!("accepted a bool result where the script requires i32");
    };
    let report = error.diagnostics().expect("source type error");
    assert_eq!(report.records()[0].code, "E0229");
    assert_eq!(
        report.excerpt(report.records()[0].span.unwrap()),
        Some("points()")
    );
    fs::remove_dir_all(project)?;
    Ok(())
}

fn dependencies(packages: &[PackageBytes]) -> Vec<&[u8]> {
    assert_eq!(packages.len(), 4);
    assert!(packages[0].root);
    assert!(packages[1..].iter().all(|p| !p.root));
    assert_eq!(
        packages
            .iter()
            .map(|p| &p.id)
            .collect::<BTreeSet<_>>()
            .len(),
        4
    );
    packages[1..]
        .iter()
        .rev()
        .map(|p| p.bytes.as_slice())
        .collect()
}

#[test]
fn dependency_loading_is_request_local_and_patches_retain_the_installed_graph() -> kagari::Result<()>
{
    let project = project_copy("sdk-binary-publication")?;
    let manifest = project.join("Kagari.toml");
    let engine = Engine::builder().build()?;
    let shared = engine.compile_package(&manifest)?;
    let score = shared.bind::<(), i32>("score")?;
    let mut frozen = shared.fixed_actor();
    let mut actor = shared.actor();
    assert_eq!(actor.call(score, ())?, 42);

    let packages = engine.export_package(&manifest)?;
    let deps = dependencies(&packages);
    let package = &packages[0].bytes;
    let archive = engine.export_app(&manifest)?;
    assert_eq!(ArtifactKind::detect(package)?, ArtifactKind::Package);
    assert_eq!(ArtifactKind::detect(&archive)?, ArtifactKind::Application);
    let package_file = project.join("server.kbc");
    let app_file = project.join("server.kapp");
    fs::write(&package_file, package)?;
    fs::write(&app_file, &archive)?;
    let selected = ArtifactInput::file(&package_file).with_dependencies(&deps);
    let loaded = engine.load(selected)?;
    let cancel = CancellationToken::default();
    let inspected = engine.load(selected.debuggable())?;
    assert_eq!(
        inspected.actor().run_entry(&cancel)?.scalar::<i32>(),
        Some(42)
    );
    assert_eq!(loaded.actor().run_entry(&cancel)?.scalar::<i32>(), Some(42));
    assert_eq!(
        engine
            .load_file(&app_file)?
            .actor()
            .run_entry(&cancel)?
            .scalar::<i32>(),
        Some(42)
    );
    assert!(matches!(
        engine.load_file(&package_file),
        Err(Error::Artifact(_))
    ));
    assert!(matches!(
        engine.load(ArtifactInput::bytes(&archive).with_dependencies(&deps)),
        Err(Error::Artifact(_))
    ));

    // An extension is a consistency check. Failed acquisition and resolution
    // must leave the source replay and any live actors on their existing base.
    fs::write(&app_file, package)?;
    assert!(
        matches!(engine.load_file(&app_file), Err(Error::Configuration(message)) if message.contains(".kbc"))
    );
    fs::write(&app_file, &archive)?;
    assert!(matches!(
        engine.load(ArtifactInput::bytes(package).with_dependencies(&deps[1..])),
        Err(Error::Artifact(_))
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        engine
            .load_file_with_cancel(project.join("absent.kbc"), &cancelled)
            .is_err_and(|error| error.is_cancelled())
    );
    assert_eq!(actor.call(score, ())?, 42);
    shared.reload_package()?;

    // A package refresh compares the complete current tree to the winning
    // installation. Repairing loot must also publish the pending combat edit.
    let combat = project.join("combat/src/lib.kgr");
    let loot = project.join("loot/src/lib.kgr");
    let before = shared.patch_predecessor();
    let original_combat = fs::read_to_string(&combat)?;
    let original_loot = fs::read_to_string(&loot)?;
    fs::write(&combat, original_combat.replace("19", "20"))?;
    fs::write(
        &loot,
        original_loot.replace("21 + rules::bonus(2)", "val old = rules::bonus(2); false"),
    )?;
    let error = shared.reload_package().unwrap_err();
    let report = error
        .diagnostics()
        .unwrap_or_else(|| panic!("expected loot type error: {error:?}"));
    assert_eq!(report.records()[0].code, "E0229");
    assert_eq!(
        report.excerpt(report.records()[0].span.unwrap()),
        Some("false")
    );
    assert_eq!(shared.patch_predecessor(), before);
    assert_eq!(actor.call(score, ())?, 42);
    let failed = shared.reload_changed().unwrap_err();
    assert_eq!(failed.diagnostics().unwrap().records()[0].code, "E0229");
    assert_eq!(shared.patch_predecessor(), before);
    fs::write(loot, original_loot)?;
    assert!(shared.reload_changed()?);
    assert_eq!(actor.call(score, ())?, 43);
    fs::write(combat, original_combat)?;
    shared.reload_package()?;
    assert_eq!(actor.call(score, ())?, 42);

    // Both clients call the same concrete generic from rules. Only the
    // dependency body changes while the root and its public handle stay put.
    let stale = stage(&shared, &archive, "base", &cancel)?;
    fs::write(
        project.join("rules/src/lib.kgr"),
        include_bytes!("fixtures/sdk/rules-v2.kgr"),
    )?;
    let replacement = engine.export_package(&manifest)?;
    let next = dependencies(&replacement);
    // Matching package names alone cannot satisfy the new dependency facts.
    assert!(matches!(
        engine.load(ArtifactInput::bytes(&replacement[0].bytes).with_dependencies(&deps)),
        Err(Error::Artifact(_))
    ));
    assert_eq!(actor.call(score, ())?, 42);
    let deployment =
        engine.load(ArtifactInput::bytes(&replacement[0].bytes).with_dependencies(&next))?;
    assert_eq!(
        deployment.actor().run_entry(&cancel)?.scalar::<i32>(),
        Some(44)
    );
    let revised = engine.export_app(&manifest)?;
    shared.publish(stage(&shared, &revised, "base", &cancel)?)?;
    assert_eq!(actor.call(score, ())?, 44);
    assert_eq!(frozen.call(score, ())?, 42);
    assert!(matches!(shared.publish(stale), Err(Error::UpdateConflict)));
    assert!(matches!(
        shared.reload_package(),
        Err(Error::MissingCompilationContext)
    ));
    assert!(matches!(
        shared.reload_changed(),
        Err(Error::MissingCompilationContext)
    ));
    assert!(matches!(
        engine.load_bytes(package),
        Err(Error::Artifact(_))
    ));
    assert_eq!(actor.call(score, ())?, 44);
    // A fresh deployment may omit bonus<i32>. This installation retains it.
    for client in ["combat", "loot"] {
        fs::write(
            project.join(client).join("src/lib.kgr"),
            include_bytes!("fixtures/sdk/no-bonus.kgr"),
        )?;
    }
    let reduced = engine.export_app(&manifest)?;
    assert_eq!(
        engine
            .load_bytes(&reduced)?
            .actor()
            .run_entry(&cancel)?
            .scalar::<i32>(),
        Some(4)
    );
    assert_eq!(actor.call(score, ())?, 44);
    shared.publish(stage(&shared, &archive, "base", &cancel)?)?;
    assert_eq!(actor.call(score, ())?, 42);
    Ok(())
}

struct Session;

impl HostType for Session {
    const NAME: &'static str = "Session";

    fn host_fields() -> Vec<HostField<Self>> {
        Vec::new()
    }
}

#[test]
fn signature_only_host_requires_an_installation_even_without_field_access() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", |module| module.host_type::<Session>())?
        .build()?;
    let source = include_str!("fixtures/sdk/app-host.kgr");
    let package = engine.export_bytes(source)?;
    let mut actor = engine.load_bytes(&package)?.actor();
    assert_eq!(
        actor
            .run_entry(&CancellationToken::default())?
            .scalar::<i32>(),
        Some(7)
    );
    assert!(matches!(
        Engine::builder().build()?.load_bytes(&package),
        Err(Error::Link(error)) if matches!(*error, LinkError::HostSchema { .. })
    ));
    assert!(matches!(
        engine.export_app_bytes(source),
        Err(Error::Artifact(_))
    ));
    Ok(())
}

#[test]
fn custom_service_is_a_package_requirement_and_cannot_ship_in_an_application() -> kagari::Result<()>
{
    let engine = Engine::builder()
        .module("game", |module| module.func("points", || 17_i32))?
        .build()?;
    let source = include_str!("fixtures/sdk/app-provider.kgr");
    let bytes = engine.export_bytes(source)?;
    let mut actor = engine.load_bytes(&bytes)?.actor();
    assert_eq!(
        actor
            .run_entry(&CancellationToken::default())?
            .scalar::<i32>(),
        Some(17)
    );
    assert!(matches!(
        engine.export_app_bytes(source),
        Err(Error::Artifact(_))
    ));
    Ok(())
}

#[test]
fn core_failures_preserve_commits_and_release_the_actor() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile(include_str!("fixtures/sdk/failure-calls.kgr"))?;
    let check = program.bind::<(i32,), i32>("check")?;
    let mut actor = program.actor();
    for (input, kind, text) in [
        (0, RuntimeErrorKind::ScriptPanic, "bad input"),
        (1, RuntimeErrorKind::AssertionFailed, "assert_eq failed"),
        (2, RuntimeErrorKind::WrongVariant, "missing input"),
        (3, RuntimeErrorKind::WrongVariant, "Result.unwrap on Err"),
        (4, RuntimeErrorKind::ScriptPanic, "not yet implemented"),
        (5, RuntimeErrorKind::ScriptPanic, "entered unreachable code"),
    ] {
        let error = actor.call(check, (input,)).unwrap_err();
        assert_eq!(error.kind(), kind, "{error:?}");
        assert!(error.to_string().contains(text), "{error:?}");
        assert_eq!(
            error.location().unwrap().function().declaration.name(),
            Some("check")
        );
    }
    assert_eq!(actor.call(check, (6,))?, 16);

    let diagnostic = program.bind::<(i32,), i32>("diagnostic")?;
    assert_eq!(actor.call(diagnostic, (0,))?, 0);
    for (input, text) in [
        (1, "quota exceeded: 1"),
        (2, "failed at 1234"),
        (3, "reserved ID 3"),
    ] {
        let error = actor.call(diagnostic, (input,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::AssertionFailed);
        assert!(error.to_string().contains(text), "{error:?}");
        assert_eq!(
            error.location().unwrap().function().declaration.name(),
            Some("diagnostic")
        );
    }
    let error = actor.call(diagnostic, (4,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic);
    assert!(error.to_string().contains("message failed"), "{error:?}");
    // Digits record the left and right operands, comparison and message, in order.
    assert_eq!(actor.call(diagnostic, (0,))?, 1234);
    Ok(())
}

#[cfg(all(feature = "std-log", feature = "stdlib"))]
#[test]
fn installed_log_is_independent_of_the_standard_profile() -> kagari::Result<()> {
    struct Capture(Arc<Mutex<Vec<log::Event>>>);

    impl log::Sink for Capture {
        fn enabled(&self, level: log::Level, _: &str) -> bool {
            level >= log::Level::Info
        }

        fn write(&self, event: log::Event) -> bool {
            if event.level == log::Level::Error {
                return false;
            }
            self.0.lock().unwrap().push(event);
            true
        }
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let engine = Engine::builder()
        .with_log_sink(Capture(events.clone()))
        .with_stdlib()
        .build()?;
    let source = include_str!("fixtures/sdk/structured-log.kgr");
    let bytes = engine.export_bytes(source)?;
    let standard = Engine::builder().with_stdlib().build()?;
    assert!(matches!(
        standard.compile(source),
        Err(Error::Preparation(_))
    ));
    assert!(matches!(standard.load_bytes(&bytes), Err(Error::Link(_))));
    let missing = Engine::builder().with_std_modules([StdModule::Log]).build();
    assert!(
        matches!(missing, Err(Error::Preparation(error)) if error.to_string().contains("installed sink"))
    );
    let logging = Engine::builder()
        .with_log_sink(Capture(events.clone()))
        .build()?;
    let program = logging.load_bytes(&bytes)?;
    assert!(
        program
            .actor()
            .call(program.bind::<(), bool>("report")?, ())?
    );
    let captured = events.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let event = &captured[0];
    assert_eq!(event.level, log::Level::Info);
    assert_eq!(event.target, "inventory");
    assert_eq!(event.message, "hello Kagari");
    assert_eq!(
        event.fields,
        [
            ("v".into(), log::Value::Text("Kagari".into())),
            ("v".into(), log::Value::Int(-3)),
            ("v".into(), log::Value::Uint(4)),
            ("f".into(), log::Value::Float(0.25)),
            ("ok".into(), log::Value::Flag(true)),
        ]
    );
    Ok(())
}
