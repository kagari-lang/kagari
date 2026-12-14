//! Keep real Cranelift output suspended across publication. The channels
//! control ordering independently of compiler speed and machine load.
use super::{AFTER, BEFORE, URI, compile};
use kagari::engine::{core_engine, with_tiered_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::jit::{JitBody, JitImage};
use kagari_runtime::compact::jit::{JitPreparation, JitPreparationError};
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

#[test]
fn late_images_cannot_cross_publication_or_survive_their_last_owner() {
    let cancel = CancellationToken::default();
    let (started, receive) = mpsc::channel();
    let (release, commands) = mpsc::channel();
    let backend = Arc::new(Gate {
        backend: CraneliftBackend::for_host().unwrap(),
        started,
        release: Mutex::new(commands),
    });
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
