use super::{ArtifactOptions, LooseFile, Request, SourceState};
use crate::{Engine, Error, Program, Result};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::AdmissionMode;
use kagari_mir::passes::OptLevel;
use std::{
    fs,
    path::{Path, PathBuf},
};

const ADD: &str = include_str!("../../../../tests/fixtures/sdk/add.kgr");
const PROVIDER: &str = include_str!("../../../../tests/fixtures/sdk/app-provider.kgr");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target")
            .join(format!("sdk-loose-{}", fastrand::u64(..)));
        fs::create_dir_all(&root)?;
        fs::write(root.join("plugin.kgr"), ADD)?;
        Ok(Self(root))
    }

    fn file(&self) -> PathBuf {
        self.0.join("plugin.kgr")
    }

    fn cache(&self) -> PathBuf {
        self.0.join("store")
    }

    fn engine(&self) -> Result<Engine> {
        Engine::builder()
            .with_compile_cache_dir(self.cache())
            .build()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Execution alone cannot distinguish a delivery hit from recompilation.
fn compile(engine: &Engine, path: &Path, hit: bool) -> Result<Program> {
    let program = engine.compile_file(path)?;
    let state = program.clone().into_replay_parts().1.unwrap();
    assert_eq!(matches!(state, SourceState::Captured(_)), hit, "{path:?}");
    Ok(program)
}

#[test]
fn cached_loose_identity_and_compilation_use_one_read() -> Result<()> {
    let fixture = Fixture::new()?;
    let path = fixture.file();
    let cancel = CancellationToken::default();
    let run = |program: &Program| -> Result<i32> {
        let add = program.bind::<(i32, i32), i32>("add")?;
        Ok(program.actor().call(add, (40, 2))?)
    };

    let cold = LooseFile::read(&path, &cancel)?;
    let subtract = ADD.replace("a + b", "a - b");
    fs::write(&path, &subtract)?;
    let initial = cold.compile(&fixture.engine()?, &cancel)?;
    assert_eq!(run(&initial)?, 42);
    assert!(matches!(
        initial.clone().into_replay_parts().1,
        Some(SourceState::Checked(_))
    ));

    let uncached = LooseFile::read(&path, &cancel)?;
    fs::write(&path, ADD)?;
    let warm = LooseFile::read(&path, &cancel)?;
    fs::remove_file(&path)?;
    let direct = uncached.compile(&Engine::builder().build()?, &cancel)?;
    assert_eq!(run(&direct)?, 38);
    initial.reload_source(&subtract)?;
    assert_eq!(run(&initial)?, 38);
    let hit = warm.compile(&fixture.engine()?, &cancel)?;
    assert_eq!(run(&hit)?, 42);
    assert!(matches!(
        hit.into_replay_parts().1,
        Some(SourceState::Captured(_))
    ));
    Ok(())
}

#[test]
fn cached_loose_first_edit_uses_startup_text_after_file_and_store_removal() -> Result<()> {
    let fixture = Fixture::new()?;
    let path = fixture.file();
    let initial = compile(&fixture.engine()?, &path, false)?;
    let live = compile(&fixture.engine()?, &path, true)?;
    let base = live.patch_predecessor();
    assert!(base.is_some());
    assert_eq!(base, initial.patch_predecessor());
    let add = live.bind::<(i32, i32), i32>("add")?;
    let mut actor = live.actor();
    let mut fixed = live.fixed_actor();
    fs::remove_file(&path)?;
    fs::remove_dir_all(fixture.cache())?;
    assert!(matches!(
        live.reload_changed(),
        Err(Error::Configuration(_))
    ));
    assert!(matches!(
        live.reload_package(),
        Err(Error::Configuration(_))
    ));
    assert!(matches!(
        live.reload_package_from(&fixture.0),
        Err(Error::Configuration(_))
    ));
    assert!(matches!(
        live.clone().into_replay_parts().1,
        Some(SourceState::Captured(_))
    ));
    let error = live
        .reload_source(&ADD.replace("a + b", "false"))
        .unwrap_err();
    let report = error.diagnostics().unwrap();
    let span = report.records()[0].span.unwrap();
    assert_eq!(report.excerpt(span), Some("false"));
    assert_eq!(live.patch_predecessor(), base);
    assert_eq!(actor.call(add, (40, 2))?, 42);
    live.reload_source(&ADD.replace("a + b", "a - b"))?;
    assert_eq!(actor.call(add, (40, 2))?, 38);
    assert_eq!(fixed.call(add, (40, 2))?, 42);
    assert!(matches!(
        live.reload_changed(),
        Err(Error::Configuration(_))
    ));
    live.reload_files([(&path, ADD)])?;
    assert_eq!(actor.call(add, (40, 2))?, 42);
    assert!(!fixture.cache().exists());
    Ok(())
}

#[test]
fn cached_loose_names_isolate_deliveries_and_text_changes_invalidate_them() -> Result<()> {
    let fixture = Fixture::new()?;
    let engine = fixture.engine()?;
    let first = fixture.file();
    let second = fixture.0.join("second.kgr");
    fs::write(&second, ADD)?;
    compile(&engine, &first, false)?;
    compile(&engine, &second, false)?;
    compile(&engine, &first, true)?;
    let modified = fs::metadata(&first)?.modified()?;
    fs::write(&first, ADD.replace("a + b", "a - b"))?;
    fs::File::options()
        .write(true)
        .open(&first)?
        .set_modified(modified)?;
    let edited = compile(&engine, &first, false)?;
    assert_eq!(
        edited
            .actor()
            .call(edited.bind::<(i32, i32), i32>("add")?, (6, 2))?,
        4
    );
    compile(&engine, &first, true)?;
    let other = compile(&engine, &second, true)?;
    assert_eq!(
        other
            .actor()
            .call(other.bind::<(i32, i32), i32>("add")?, (6, 2))?,
        8
    );
    Ok(())
}

#[test]
fn cached_loose_relinks_current_callbacks_but_rechecks_changed_contracts() -> Result<()> {
    let fixture = Fixture::new()?;
    let path = fixture.file();
    fs::write(&path, PROVIDER)?;
    let builder = || Engine::builder().with_compile_cache_dir(fixture.cache());
    for (points, hit) in [(17_i32, false), (23, true)] {
        let engine = builder()
            .module("game", |m| m.func("points", move || points))?
            .build()?;
        let live = compile(&engine, &path, hit)?;
        assert_eq!(live.actor().run_entry()?.scalar::<i32>(), Some(points));
        if hit {
            live.reload_source(&PROVIDER.replace("points()", "points() + 1"))?;
            assert_eq!(live.actor().run_entry()?.scalar::<i32>(), Some(points + 1));
        }
    }
    let other = builder()
        .module("game", |m| m.func("points", || false))?
        .build()?;
    let error = other.compile_file(&path).err().unwrap();
    assert_eq!(error.diagnostics().unwrap().records()[0].code, "E0229");
    Ok(())
}

#[test]
fn cached_loose_requires_matching_overflow_and_delivery_policy() -> Result<()> {
    let fixture = Fixture::new()?;
    let engine = fixture.engine()?;
    let path = fixture.file();
    let checked = compile(&engine, &path, false)?;
    assert!(checked.overflow_checks());
    let wrapping = Engine::builder()
        .with_compile_cache_dir(fixture.cache())
        .with_overflow_checks(false)
        .build()?;
    assert!(!compile(&wrapping, &path, false)?.overflow_checks());
    let hit = compile(&wrapping, &path, true)?;
    hit.reload_source(&ADD.replace("a + b", "a - b"))?;
    assert_eq!(
        hit.actor()
            .call(hit.bind::<(i32, i32), i32>("add")?, (i32::MIN, 1))?,
        i32::MAX
    );

    let session = engine.source_session(Some("/"))?;
    let cancel = CancellationToken::default();
    let load = |options: ArtifactOptions, admission| -> Result<bool> {
        let mut request = Request::loose(
            engine.cache_policy(),
            &options,
            &session,
            path.to_str().unwrap(),
            ADD,
            admission,
        )?
        .unwrap();
        Ok(request.load(&cancel).is_some())
    };
    let options = || engine.artifact_options(&cancel);
    assert!(load(options(), AdmissionMode::Tooling)?);
    assert!(!load(options(), AdmissionMode::Execution)?);
    let mut changed = options();
    changed.retain_source = true;
    assert!(!load(changed, AdmissionMode::Tooling)?);
    let mut changed = options();
    changed.lowering.optimization.level = if changed.lowering.optimization.level == OptLevel::Debug
    {
        OptLevel::Release
    } else {
        OptLevel::Debug
    };
    assert!(!load(changed, AdmissionMode::Tooling)?);
    session.set_max_semantic_diagnostics(17);
    assert!(!load(options(), AdmissionMode::Tooling)?);
    Ok(())
}

#[test]
fn loose_cache_needs_an_explicit_directory_and_a_live_request() -> Result<()> {
    let fixture = Fixture::new()?;
    let file = fixture.file();
    compile(&Engine::builder().build()?, &file, false)?;
    let workspace = Engine::builder()
        .with_compile_cache_dir(fixture.cache())
        .with_compile_cache()
        .build()?;
    compile(&workspace, &file, false)?;
    assert!(!fixture.0.join("target").exists());
    let engine = fixture.engine()?;
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        engine.compile_file_with_cancel(&file, &stopped),
        Err(Error::Cancelled)
    ));
    engine.compile(ADD)?;
    engine.compile_module("app", ADD)?;
    engine.load_bytes(&engine.export_bytes(ADD)?)?;
    assert!(!fixture.cache().exists());
    Ok(())
}

#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
#[test]
fn loose_debug_server_neither_creates_nor_reads_deliveries() -> Result<()> {
    let fixture = Fixture::new()?;
    let debug = Engine::builder()
        .with_compile_cache_dir(fixture.cache())
        .with_debug_server(([127, 0, 0, 1], 0).into())
        .build()?;
    compile(&debug, &fixture.file(), false)?;
    assert!(!fixture.cache().exists());
    compile(&fixture.engine()?, &fixture.file(), false)?;
    compile(&debug, &fixture.file(), false)?;
    compile(&fixture.engine()?, &fixture.file(), true)?;
    Ok(())
}
