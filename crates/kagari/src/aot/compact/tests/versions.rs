#[cfg(windows)]
use super::IMAGE_FILE;
#[cfg(target_os = "macos")]
use super::verify_deployment;
use super::{AotBackend, AotBuild, AotPolicy, CancellationToken, CompactArtifact, TestDirectory};
use crate::{
    Engine, Error,
    advanced::FutureRoot,
    aot::{AotBundle, LibraryOwner},
};
use kagari_bytecode::patch::{Function, Part, Patch};
#[cfg(target_os = "macos")]
use libloading::Library;
#[cfg(windows)]
use libloading::os::windows::Library;
#[cfg(target_os = "macos")]
use std::fs;
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Weak},
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/aot/versions.kgr");

struct Lease {
    owner: Weak<LibraryOwner>,
    #[cfg(windows)]
    path: PathBuf,
}

impl Lease {
    #[track_caller]
    fn expect(&self, live: bool) {
        assert_eq!(self.owner.upgrade().is_some(), live);
        // GetModuleHandleExW observes an existing mapping without loading it.
        // Its temporary counted handle drops before the next observation.
        #[cfg(windows)]
        assert_eq!(
            Library::open_already_loaded(&self.path).is_ok(),
            live,
            "{}",
            self.path.display()
        );
    }
}

fn build(
    engine: &Engine,
    path: &Path,
    source: &str,
    cancel: &CancellationToken,
) -> (AotBundle, Lease) {
    let bytes = engine.export_bytes(source).unwrap();
    let artifact = CompactArtifact::from_bytes(&bytes, cancel).unwrap();
    let build = AotBuild::prepare(
        artifact,
        AotBackend::LlvmReloadable { packages: None },
        cancel,
    )
    .unwrap()
    .unwrap();
    #[cfg(target_os = "macos")]
    let ir = build.test_ir().to_owned();
    build.publish(path, cancel).unwrap();
    #[cfg(windows)]
    // SAFETY: immutable test product in a unique private directory.
    let bundle = unsafe { AotBundle::load(path, cancel) }.unwrap();
    #[cfg(target_os = "macos")]
    let bundle = {
        let mut deployment = verify_deployment(path, cancel).unwrap();
        fs::write(path.join("local.ll"), ir).unwrap();
        let clang = PathBuf::from(env::var_os("KAGARI_LLVM_BIN").unwrap()).join("clang");
        assert!(
            Command::new(clang)
                .current_dir(path)
                .args([
                    "-O2",
                    "-shared",
                    "-Wno-override-module",
                    "local.ll",
                    "-o",
                    "local.dylib"
                ])
                .status()
                .unwrap()
                .success()
        );
        // The independently inspected Win64 frames describe only the PE.
        // Reserve a larger budget for these fixed small local test bodies.
        for body in &mut deployment.bodies {
            body.metadata.stack_bytes = body.metadata.stack_bytes.max(32 * 1024);
        }
        // SAFETY: same fixed verified fixture, table and host C ABI.
        unsafe {
            AotBundle::resolve(
                deployment,
                Library::new(path.join("local.dylib")).unwrap(),
                cancel,
            )
        }
        .unwrap()
    };
    let lease = Lease {
        owner: Arc::downgrade(&bundle.owner),
        #[cfg(windows)]
        path: path.canonicalize().unwrap().join(IMAGE_FILE),
    };
    lease.expect(true);
    (bundle, lease)
}

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
#[test]
#[ignore = "requires Windows x64 MSVC and LLVM 23.x"]
fn native_successor_unmaps_dll_in_child() {
    const CHILD: &str = "KAGARI_TEST_DLL_RETIREMENT";
    if env::var_os(CHILD).is_none() {
        let name = concat!(module_path!(), "::native_successor_unmaps_dll_in_child")
            .split_once("::")
            .unwrap()
            .1;
        let output = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    exercise();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires LLVM 23.x and clang"]
fn native_successor_retargeted_lease_control() {
    exercise();
}

fn exercise() {
    let dir = TestDirectory::new();
    let c = CancellationToken::default();
    let engine = Engine::builder().build().unwrap();
    let version = |name: &str, n: i32| {
        build(
            &engine,
            &dir.0.join(name),
            &SOURCE
                .replace("x + 1", &format!("x + {n}"))
                .replace("100 +", &format!("{} +", 100 * n))
                .replace(
                    "    damage(10)\n",
                    &format!("    damage(10) + {}\n", 100 * (n - 1)),
                ),
            &c,
        )
    };
    let (one, first) = version("one", 1);
    let program = engine.link_aot(one, AotPolicy::AllowFallback, &c).unwrap();
    let predecessor = program.patch_predecessor().unwrap();
    let save = program.bind_struct::<(i32,)>("save").unwrap();
    let read = program.bind_method::<(), i32>("Saved", "read").unwrap();
    let delayed = program.bind_async::<(), i32>("delayed").unwrap();
    let consume = program
        .bind_async::<(FutureRoot<i32>,), i32>("consume")
        .unwrap();
    let mut lag = program.fixed_actor();
    let mut actor = program.actor();
    actor.start_backend_observation();
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(11));
    assert_eq!(actor.take_backend_observation().unwrap().aot, 1);
    let old = actor.call_struct(&save, (2,)).unwrap();
    assert_eq!(actor.call_method(&old, &read, ()).unwrap(), 22);
    let other = lag.call_struct(&save, (2,)).unwrap();
    assert_eq!(lag.call_method(&other, &read, ()).unwrap(), 22);
    let cold = actor.create_future(delayed, (), &c).unwrap();
    let queued = actor.submit(delayed, ()).unwrap();
    let entry = actor.start_entry().unwrap();
    let (bad, rejected) = version("wrong", 5);
    assert!(program.prepare_aot([0; 32], bad, &c).is_err());
    rejected.expect(false);
    let (drop_candidate, cancelled) = version("cancel", 5);
    let draft = program
        .prepare_aot(predecessor, drop_candidate, &c)
        .unwrap();
    let stop = CancellationToken::default();
    stop.cancel();
    assert!(program.publish_with_cancel(draft, &stop).is_err());
    cancelled.expect(false);
    assert_eq!(program.patch_predecessor(), Some(predecessor));
    let (sibling, stale) = version("stale", 5);
    let draft = program.prepare_aot(predecessor, sibling, &c).unwrap();
    let (two, second) = version("two", 3);
    program
        .publish(program.prepare_aot(predecessor, two, &c).unwrap())
        .unwrap();
    assert!(matches!(program.publish(draft), Err(Error::UpdateConflict)));
    stale.expect(false);
    assert_eq!(actor.call_method(&old, &read, ()).unwrap(), 26);
    assert_eq!(lag.call_method(&other, &read, ()).unwrap(), 22);
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(213));
    let pending = actor.submit(consume, (&cold,)).unwrap();
    actor.drive_ready().unwrap();
    for task in [&queued, &pending] {
        assert_eq!(actor.read_outcome(&task.outcome().unwrap()).unwrap(), 113);
    }
    // The queued v1 entry lacks v2's added 200, but calls the v2 damage.
    assert_eq!(
        entry.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(13)
    );
    drop((cold, queued, pending, entry));
    let middle = actor.call_struct(&save, (2,)).unwrap();
    let (three, third) = version("three", 5);
    program
        .publish(
            program
                .prepare_aot(program.patch_predecessor().unwrap(), three, &c)
                .unwrap(),
        )
        .unwrap();
    for saved in [&old, &middle] {
        assert_eq!(actor.call_method(saved, &read, ()).unwrap(), 30);
    }
    first.expect(true);
    second.expect(true);
    drop((old, middle));
    actor.collect_idle().unwrap();
    second.expect(false);
    first.expect(true);
    drop(other);
    drop(lag);
    first.expect(false);
    third.expect(true);
    drop((actor, program));
    third.expect(false);
}

#[test]
#[ignore = "requires LLVM 23.x"]
fn native_successor_after_bytecode_uses_general_entry_until_remount() {
    let c = CancellationToken::default();
    let dir = TestDirectory::new();
    let engine = Engine::builder().build().unwrap();
    let (first, lease) = build(&engine, &dir.0.join("base"), SOURCE, &c);
    let program = engine
        .link_aot(first, AotPolicy::AllowFallback, &c)
        .unwrap();
    let mut actor = program.actor();
    let old = actor
        .call_struct(&program.bind_struct::<(i32,)>("save").unwrap(), (2,))
        .unwrap();
    let read = program.bind_method::<(), i32>("Saved", "read").unwrap();
    let before = program.patch_predecessor().unwrap();
    let bytes = engine
        .export_bytes(&SOURCE.replace("x + 1", "x + 3"))
        .unwrap();
    let input = CompactArtifact::from_bytes(&bytes, &c).unwrap();
    let draft = input.program().program();
    let body = draft
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("damage"))
        .unwrap();
    let owner = body.identity.module().clone();
    let mut part = Part::new(owner.clone());
    part.module.constants = draft.modules[draft.root.index()].constants.clone();
    let change = Patch {
        modules: vec![part],
        functions: vec![Function::Replace(body.clone())],
        source_manifest: draft.source_manifest.clone(),
        ..Patch::default()
    };
    let encoded = change.encode(before, &c).unwrap();
    program
        .publish(
            program
                .prepare_patch(&encoded, &[owner].into(), &c)
                .unwrap(),
        )
        .unwrap();
    actor.start_backend_observation();
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(13));
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.aot, counts.interpreted), (1, 1));
    assert_eq!(actor.call_method(&old, &read, ()).unwrap(), 26);
    lease.expect(true);
    let (third, _) = build(
        &engine,
        &dir.0.join("replace"),
        &SOURCE.replace("x + 1", "x + 5"),
        &c,
    );
    program
        .publish(
            program
                .prepare_aot(program.patch_predecessor().unwrap(), third, &c)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(actor.call_method(&old, &read, ()).unwrap(), 30);
    drop(old);
    actor.collect_idle().unwrap();
    lease.expect(false);
}

#[test]
#[ignore = "requires LLVM 23.x"]
fn native_successor_keeps_lazy_storage_and_installed_core() {
    let c = CancellationToken::default();
    let dir = TestDirectory::new();
    let engine = Engine::builder().build().unwrap();
    let source = include_str!("../../../../tests/fixtures/aot/lazy.kgr");
    let (initial, first) = build(&engine, &dir.0.join("lazy"), source, &c);
    let program = engine
        .link_aot(initial, AotPolicy::RequireEntry, &c)
        .unwrap();
    let mut actor = program.actor();
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(17));
    let before = program.patch_predecessor().unwrap();
    let (invalid, bad) = build(
        &engine,
        &dir.0.join("changed"),
        &source.replace("= 7", "= 8"),
        &c,
    );
    assert!(program.prepare_aot(before, invalid, &c).is_err());
    bad.expect(false);
    let (next, second) = build(
        &engine,
        &dir.0.join("valid"),
        &source.replace("81.0", "100.0"),
        &c,
    );
    program
        .publish(program.prepare_aot(before, next, &c).unwrap())
        .unwrap();
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(19));
    assert_eq!(
        program.actor().run_entry().unwrap().scalar::<i32>(),
        Some(18)
    );
    first.expect(true);
    second.expect(true);
    drop((program, actor));
    first.expect(false);
    second.expect(false);
}
