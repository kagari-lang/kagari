//! Script suites exercise the public SDK with one installed Rust provider.
use crate::{
    Engine, Error, Executable, Result, RuntimeErrorKind, RuntimeLimits,
    advanced::{BindError, CancellationToken},
};
use std::{
    mem,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sdk")
        .join(name)
}

#[test]
fn private_cases_keep_host_effects_and_reset_script_state() -> Result<()> {
    let project = fixture("suite");
    let cache = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("suite-cache-{}", fastrand::u64(..)));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let cancel = CancellationToken::default();
    let signal = cancel.clone();
    let engine = Engine::builder()
        .with_compile_cache_dir(&cache)
        .module("game", |module| {
            module.func("emit", move |value: i32| {
                sink.lock().unwrap().push(value);
                signal.cancel();
            })
        })?
        .build()?;
    let suite = engine.compile_tests(&project)?;
    let mut cases = suite.cases();
    assert_eq!(cases.len(), 2);
    let fail = cases.next().unwrap();
    let record = cases.next().unwrap();
    assert_eq!(fail.name(), "fixtures::private::fail");
    assert_eq!(record.name(), "fixtures::private::record");
    assert!(Path::new(record.source_name()).ends_with("src/lib.kgr"));
    let source = include_str!("../../../tests/fixtures/sdk/suite/src/lib.kgr");
    assert_eq!(&source[record.byte_range()], "record");
    let drain = || mem::take(&mut *events.lock().unwrap());
    assert!(drain().is_empty());
    #[cfg(feature = "cancellation")]
    {
        assert!(
            record
                .run_with_cancel(&cancel)
                .is_err_and(|e| e.is_cancelled())
        );
        assert_eq!(drain(), [1]);
    }
    let Err(Error::Execution(error)) = fail.run() else {
        panic!("expected the marked body to panic");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic);
    assert!(error.location().and_then(|loc| loc.source()).is_some());
    assert_eq!(drain(), [10]);
    assert!(
        record
            .run_with_cancel(&cancel)
            .is_err_and(|e| e.is_cancelled())
    );
    assert!(drain().is_empty());
    for _ in 0..2 {
        record.run()?;
        assert_eq!(drain(), [1, 2]);
    }
    assert!(!cache.exists());
    assert!(
        engine
            .compile_tests_with_cancel(&project, &cancel)
            .is_err_and(|e| e.is_cancelled())
    );
    Ok(())
}

#[test]
fn suites_leave_main_idle_preserve_limits_and_never_publish_tests() -> Result<()> {
    let manifest = fixture("application").join("Kagari.toml");
    let engine = Engine::builder().build()?;
    let suite = engine.compile_tests(&manifest)?;
    let case = suite.cases().next().unwrap();
    assert_eq!(case.name(), "application::verify");
    case.run()?;
    let limited = Engine::builder()
        .with_runtime_limits(RuntimeLimits {
            max_stack_bytes: 1024,
            ..Default::default()
        })
        .build()?
        .compile_tests(&manifest)?;
    let result = limited.cases().next().unwrap().run();
    assert!(
        matches!(result, Err(Error::Execution(e)) if e.kind() == RuntimeErrorKind::StackOverflow)
    );
    let production = engine.compile_package(&manifest)?;
    for name in ["verify", "__kg_test_0"] {
        assert!(matches!(
            production.bind::<(), ()>(name),
            Err(Error::Bind(BindError::Missing))
        ));
    }
    Ok(())
}
