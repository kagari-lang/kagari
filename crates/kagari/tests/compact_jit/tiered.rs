//! Keep real Cranelift output suspended across publication. The channels
//! control ordering independently of compiler speed and machine load.
use super::{AFTER, BEFORE, URI, compile, counted_entries, opcode_pc, scratch_for};
use kagari::engine::{core_engine, with_tiered_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitBody, JitImage},
};
use kagari_runtime::{
    compact::jit::{JitPreparation, JitPreparationError},
    error::RuntimeErrorKind,
};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(20);

struct Gate {
    backend: CraneliftBackend,
    started: Sender<CancellationToken>,
    release: Mutex<Receiver<bool>>,
}

// SAFETY: Forward the complete immutable projection and return the original
// owned image unchanged. A rejected image is dropped before reporting failure.
unsafe impl JitPreparation for Gate {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let image = self
            .backend
            .compile_jit(bodies, cancel)
            .map_err(|e| JitPreparationError::Compile(format!("{e:?}")))?;
        self.started.send(cancel.clone()).unwrap();
        if self.release.lock().unwrap().recv_timeout(WAIT).unwrap() {
            Ok(image)
        } else {
            Err(JitPreparationError::Compile("controlled failure".into()))
        }
    }
}

fn until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < WAIT,
            "timed out waiting for background compilation"
        );
        thread::yield_now();
    }
}

fn gated_backend() -> (Arc<Gate>, Receiver<CancellationToken>, Sender<bool>) {
    let (started, receive) = mpsc::channel();
    let (release, commands) = mpsc::channel();
    let backend = Arc::new(Gate {
        backend: CraneliftBackend::for_host().unwrap(),
        started,
        release: Mutex::new(commands),
    });
    (backend, receive, release)
}

#[test]
fn late_images_cannot_cross_publication_or_survive_their_last_owner() {
    let cancel = CancellationToken::default();
    let (backend, receive, release) = gated_backend();
    let owner = Arc::downgrade(&backend);
    let program = core_engine(&cancel)
        .unwrap()
        .with_tiered_jit(backend)
        .unwrap()
        .link(compile(URI, BEFORE, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let step = program.bind::<(i32, i32), i32>("step").unwrap();
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let mut actor = program.runtime(Default::default());
                for _ in 0..128 {
                    assert_eq!(actor.call_with_cancel(step, (7, 2), &cancel).unwrap(), 9);
                }
                assert_eq!(actor.jit_entries(), 0);
            });
        }
    });
    let old = receive.recv_timeout(WAIT).unwrap();
    assert!(old.check().is_ok());
    let update = program
        .prepare_update(compile(URI, AFTER, &cancel).program().clone(), &cancel)
        .unwrap();
    program.publish(update).unwrap();
    assert!(old.check().is_err());
    let mut actor = program.runtime(Default::default());
    for _ in 0..128 {
        assert_eq!(actor.call_with_cancel(step, (7, 2), &cancel).unwrap(), 5);
    }
    assert_eq!(actor.jit_entries(), 0);
    release.send(true).unwrap();
    let current = receive.recv_timeout(WAIT).unwrap();
    assert!(current.check().is_ok());
    assert_eq!(program.tiered_stats().unwrap().entries, 0);
    release.send(true).unwrap();
    until(|| {
        assert_eq!(actor.call_with_cancel(step, (7, 2), &cancel).unwrap(), 5);
        actor.jit_entries() != 0
    });
    let stats = program.tiered_stats().unwrap();
    assert_eq!((stats.batches, stats.entries), (1, 1));
    assert!(stats.code_bytes > 0 && stats.first_error.is_none());

    // A failed optional job leaves the previous batch usable. No retry
    // storm, and no replacement of an active entry by failed code.
    let flag = program.bind::<(bool,), bool>("bool_identity").unwrap();
    for _ in 0..128 {
        assert!(actor.call_with_cancel(flag, (true,), &cancel).unwrap());
    }
    let failed = receive.recv_timeout(WAIT).unwrap();
    assert_ne!(failed, current);
    release.send(false).unwrap();
    until(|| program.tiered_stats().unwrap().first_error.is_some());
    let before = actor.jit_entries();
    for _ in 0..128 {
        assert!(!actor.call_with_cancel(flag, (false,), &cancel).unwrap());
    }
    assert_eq!(actor.call_with_cancel(step, (7, 2), &cancel).unwrap(), 5);
    assert_eq!(actor.jit_entries(), before + 1);
    assert!(
        program
            .tiered_stats()
            .unwrap()
            .first_error
            .unwrap()
            .contains("controlled failure")
    );

    let wide = program.bind::<(i64, i64), i64>("wide_add").unwrap();
    for _ in 0..128 {
        assert_eq!(actor.call_with_cancel(wide, (1, 2), &cancel).unwrap(), 3);
    }
    let last = receive.recv_timeout(WAIT).unwrap();
    drop(program);
    assert!(last.check().is_ok());
    drop(actor);
    assert!(last.check().is_err());
    release.send(true).unwrap();
    until(|| owner.upgrade().is_none());
    assert!(receive.try_recv().is_err());
}

#[test]
fn an_interface_caller_uses_a_method_published_in_a_later_batch() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/uniform-interface.kgr");
    // Different field ordinals rule out replacing the entire interface call.
    // Build both boxes locally so the shallow actor needs no static initializer.
    let source = SOURCE.replacen("self.left", "self.right", 1).replace(
        "receiver = RECEIVER;",
        "receiver = First { left: 41, right: 73 };",
    );
    let cancel = CancellationToken::default();
    let product = compile("memory:///uniform-interface.kgr", &source, &cancel);
    let pc = opcode_pc(&product, "selected", Opcode::CallInterface);
    let limits = scratch_for(&product, &["selected"]);
    let (backend, receive, release) = gated_backend();
    let program = core_engine(&cancel)
        .unwrap()
        .with_tiered_jit(backend)
        .unwrap()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let selected = program.bind::<(bool,), i32>("selected").unwrap();
    let mut actor = program.runtime(Default::default());
    let mut shallow = program.runtime(limits);

    // Only the compiled caller's Runtime fallback samples Second.read.
    let mut publish_next = |batch, first, expected| {
        for _ in 0..128 {
            assert_eq!(actor.call(selected, (first,)).unwrap(), expected);
        }
        receive.recv_timeout(WAIT).unwrap();
        release.send(true).unwrap();
        until(|| {
            let stats = program.tiered_stats().unwrap();
            assert!(stats.first_error.is_none(), "{:?}", stats.first_error);
            stats.batches == batch
        });
        assert_eq!(program.tiered_stats().unwrap().entries, batch);

        actor.start_backend_observation();
        assert_eq!(actor.call(selected, (false,)).unwrap(), 19);
        let counts = actor.take_backend_observation().unwrap();
        (counts.interpreted, counts.jit, counts.aot)
    };

    assert_eq!(publish_next(1, false, 19), (1, 1, 0));
    let error = shallow.call(selected, (false,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(error.location().unwrap().word_pc(), pc);

    assert_eq!(publish_next(2, false, 19), (0, 2, 0));
    // First.read is still cold and must not use Second's private entry.
    let error = shallow.call(selected, (true,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(error.location().unwrap().word_pc(), pc);
    if !EXECUTION_CANCELLATION {
        assert_eq!(shallow.call(selected, (false,)).unwrap(), 19);
    }
    // Publishing First must retain Second's earlier binding and owner.
    assert_eq!(publish_next(3, true, 73), (0, 2, 0));
    if !EXECUTION_CANCELLATION {
        assert_eq!(shallow.call(selected, (true,)).unwrap(), 73);
        assert_eq!(shallow.call(selected, (false,)).unwrap(), 19);
    }
    let before = actor.jit_entries();
    assert_eq!(actor.call(selected, (false,)).unwrap(), 19);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
}

#[test]
fn required_entry_is_already_installed_before_the_first_call() {
    let cancel = CancellationToken::default();
    let engine = with_tiered_jit(core_engine(&cancel).unwrap().require_jit_entry()).unwrap();
    let program = engine.link(compile(URI, BEFORE, &cancel), &cancel).unwrap();
    assert!(program.native_code_bytes() > 0);
    assert!(program.tiered_stats().is_none());
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
    assert!(actor.jit_entries() > 0);
}

#[test]
fn retained_loop_rebinds_only_ordinary_edges_and_retires_their_proofs() {
    const FILE: &str = "memory:///retained-loop.kgr";
    const OLD: &str = include_str!("../fixtures/embedding/jit/retained-loop-v1.kgr");
    const NEW: &str = include_str!("../fixtures/embedding/jit/retained-loop-v2.kgr");

    let cancel = CancellationToken::default();
    let (backend, receive, release) = gated_backend();
    release.send(true).unwrap();
    let program = core_engine(&cancel)
        .unwrap()
        .with_jit(backend)
        .link(compile(FILE, OLD, &cancel), &cancel)
        .unwrap()
        .into_shared();
    receive.recv_timeout(WAIT).unwrap();
    let save = program.bind::<(i32,), ()>("save").unwrap();
    let invoke = program.bind::<(i32, i32), i32>("invoke").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.call(save, (7,)).unwrap();

    let install = |source| {
        release.send(true).unwrap();
        let next = compile(FILE, source, &cancel);
        let update = program
            .prepare_update(next.program().clone(), &cancel)
            .unwrap();
        receive.recv_timeout(WAIT).unwrap();
        program.publish(update).unwrap();
    };
    install(NEW);
    // The old body adds 10 and keeps 7. Each iteration now adds i + 2.
    let mut run = || {
        let before = actor.jit_entries();
        assert_eq!(actor.call(invoke, (4, 0)).unwrap(), 31);
        actor.jit_entries() - before
    };
    assert_eq!(run(), counted_entries(2, 6));
    if !EXECUTION_CANCELLATION {
        until(|| {
            assert_eq!(run(), counted_entries(2, 6));
            receive.try_recv().is_ok()
        });
        release.send(true).unwrap();
        // With physical accounting enabled, four surviving calls cannot
        // look like the two public entries of the expanded loop.
        until(|| run() == 2);
    }
    let failure = actor.call(invoke, (1, i32::MAX - 1)).unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::ScriptTrap);
    let site = failure.location().unwrap();
    assert_eq!(site.epoch(), 1);
    assert_eq!(site.function().declaration.name(), Some("helper"));

    // Returning to the first source gives the actor a new, effectful
    // implementation. The published expansion must no longer be selected.
    install(OLD);
    assert_eq!(actor.call(invoke, (4, 0)).unwrap(), 27);
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(3));
}
