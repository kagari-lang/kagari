//! Keep real Cranelift output suspended across publication. The channels
//! control ordering independently of compiler speed and machine load.
use super::{
    AFTER, BEFORE, URI, compile, counted_entries, function_ref, link_jit, opcode_pc,
    scalar_cfg::stripped, scratch_for,
};
#[cfg(feature = "stdlib")]
use super::{effect_calls::unused_host_engine, release_lowering};
use crate::patch::replacement;
#[cfg(feature = "stdlib")]
use kagari::engine::source::{prepare, standard};
use kagari::{
    Engine,
    engine::{core_engine, with_tiered_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::scalar::Rejection,
    patch::{Directory, Function, Part, Patch},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, encode},
};
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::jit::{JitBody, JitImage};
use kagari_runtime::{
    compact::{
        ArrayRoot, DriveStatus, FutureRoot, LinkError, Program, Runtime, TypedFunc,
        jit::{EntryRejection, JitPreparation, JitPreparationError},
        patch::Error as PatchError,
    },
    error::RuntimeErrorKind,
};
#[cfg(feature = "stdlib")]
use kagari_source::source::SourceFile;
#[cfg(feature = "stdlib")]
use kagari_stdlib::io;
use std::{
    collections::HashSet,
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
        target_end: usize,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let image = self
            .backend
            .compile_jit(bodies, target_end, cancel)
            .map_err(|e| JitPreparationError::Compile(format!("{e:?}")))?;
        // Independently sampled children may finish after the controller exits.
        if self.started.send(cancel.clone()).is_err() {
            return Ok(image);
        }
        match self.release.lock().unwrap().recv_timeout(WAIT) {
            // Closing the controller opens the gate for all remaining jobs.
            Ok(true) | Err(mpsc::RecvTimeoutError::Disconnected) => Ok(image),
            Ok(false) => Err(JitPreparationError::Compile("controlled failure".into())),
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("timed out waiting for JIT release"),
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
                // Sampling must enqueue the first batch even if every
                // actor is measuring coverage during warmup.
                actor.start_backend_observation();
                for _ in 0..128 {
                    assert_eq!(actor.call_with_cancel(step, (7, 2), &cancel).unwrap(), 9);
                }
                assert_eq!(actor.jit_entries(), 0);
                assert_eq!(actor.take_backend_observation().unwrap().interpreted, 128);
            });
        }
    });
    let old = receive.recv_timeout(WAIT).unwrap();
    assert!(old.check().is_ok());
    let product = compile(URI, AFTER, &cancel);
    let index = product
        .program()
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("step"))
        .unwrap();
    let (patch, owners) = replacement(product.program(), index, &cancel);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let update = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, &cancel)
        .unwrap();
    program.publish(update).unwrap();
    // A publication shares the installation worker. Its old image may
    // finish but cannot publish this retired definition.
    assert!(old.check().is_ok());
    let mut actor = program.runtime(Default::default());
    for _ in 0..128 {
        assert_eq!(actor.call_with_cancel(step, (7, 2), &cancel).unwrap(), 5);
    }
    assert_eq!(actor.jit_entries(), 0);
    release.send(true).unwrap();
    let current = receive.recv_timeout(WAIT).unwrap();
    assert_ne!(old, current);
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

    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let mut actor = program.runtime(Default::default());
                for _ in 0..128 {
                    assert_eq!(actor.call(step, (7, 2)).unwrap(), 5);
                }
                assert_eq!(actor.jit_entries(), 128);
            });
        }
    });
    assert_eq!(program.tiered_stats().unwrap(), stats);
    assert!(receive.try_recv().is_err());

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
fn independent_loop_coverage_survives_reversed_arrival() {
    // The same exports become hot in opposite orders. A different addend per
    // root also catches using a batch-local index as the wire body index.
    const ROOTS: usize = 17;
    let functions: String = (0..ROOTS)
        .map(|id| {
            format!(
                "pub fn tick{id}(n: i32) -> i32 {{
                    var i = 0;
                    var sum = {id};
                    while i < n {{ sum += i % 97; i += 1; }}
                    sum
                }}\n"
            )
        })
        .collect();
    let cancel = CancellationToken::default();
    let source = format!("use core::cmp::PartialOrd;\n{functions}");
    let product = compile("memory:///tier-order.kgr", &source, &cancel);
    let mut order: Vec<_> = (0..ROOTS).collect();
    for _ in 0..2 {
        let engine = with_tiered_jit(core_engine(&cancel).unwrap()).unwrap();
        let input = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
        let program = engine.link(input, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        let roots: Vec<_> = (0..ROOTS)
            .map(|id| program.bind::<(i32,), i32>(&format!("tick{id}")).unwrap())
            .collect();
        for (position, &id) in order.iter().enumerate() {
            for _ in 0..12 {
                assert_eq!(actor.call(roots[id], (10,)).unwrap(), 45 + id as i32);
            }
            // Wait for each independent job. Coalescing queued jobs must
            // not be necessary to keep a later entry eligible.
            until(|| {
                let stats = program.tiered_stats().unwrap();
                assert!(
                    stats.first_error.is_none(),
                    "tick{id} at {position}: {stats:?}"
                );
                stats.entries > position
            });
        }
        actor.start_backend_observation();
        for (id, &root) in roots.iter().enumerate() {
            assert_eq!(actor.call(root, (50003,)).unwrap(), 2_398_968 + id as i32);
        }
        let seen = actor.take_backend_observation().unwrap();
        assert_eq!((seen.jit, seen.interpreted), (ROOTS as u64, 0));
        order.reverse();
    }
}

#[cfg(feature = "stdlib")]
#[test]
fn synchronous_reentry_keeps_the_outer_snapshot_across_publication() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/tier-reentry.kgr");
    let cancel = CancellationToken::default();
    let (arrived, paused) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let first = Mutex::new(Some(wait));
    let output = io::bindings(move |text, _| {
        assert_eq!(text, "publish");
        if let Some(wait) = first.lock().unwrap().take() {
            arrived.send(()).unwrap();
            wait.recv_timeout(WAIT).unwrap();
        }
        Ok(())
    });
    let (session, engine) = standard(output, None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///tier-reentry.kgr", SOURCE))
        .unwrap();
    let product = prepare(&checked, &release_lowering(&cancel)).unwrap();
    let (backend, receive, release) = gated_backend();
    let program = engine
        .with_tiered_jit(backend)
        .unwrap()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let pair = program.bind::<(bool, bool), i32>("pair").unwrap();
    let mut warm = program.runtime(Default::default());

    // Compile the outer function without ever running its callback.
    for _ in 0..128 {
        assert_eq!(warm.call(pair, (false, false)).unwrap(), 0);
    }
    receive.recv_timeout(WAIT).unwrap();
    release.send(true).unwrap();
    until(|| program.tiered_stats().unwrap().entries == 1);

    thread::scope(|scope| {
        scope.spawn(|| {
            let mut actor = program.runtime(Default::default());
            let mut run = || {
                actor.start_backend_observation();
                assert_eq!(actor.call(pair, (true, true)).unwrap(), 42);
                let seen = actor.take_backend_observation().unwrap();
                (seen.jit, seen.interpreted)
            };
            // Both from_fn callbacks share the drive's cutoff, including
            // the second reentry after another actor uses the new entry.
            assert_eq!(run(), (1, 2));
            assert_eq!(run(), (3, 0));
        });
        paused.recv_timeout(WAIT).unwrap();
        for _ in 0..128 {
            assert_eq!(warm.call(pair, (true, false)).unwrap(), 42);
        }
        receive.recv_timeout(WAIT).unwrap();
        release.send(true).unwrap();
        until(|| program.tiered_stats().unwrap().entries == 2);
        let before = warm.jit_entries();
        assert_eq!(warm.call(pair, (true, false)).unwrap(), 42);
        assert_eq!(warm.jit_entries(), before + 3);
        resume.send(()).unwrap();
    });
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

    assert_eq!(publish_next(2, false, 19), (0, 1, 0));
    // First.read is still cold and must not use Second's private entry.
    let error = shallow.call(selected, (true,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(error.location().unwrap().word_pc(), pc);
    assert_eq!(shallow.call(selected, (false,)).unwrap(), 19);
    // Publishing First must retain Second's earlier binding and owner.
    assert_eq!(publish_next(3, true, 73), (0, 1, 0));
    assert_eq!(shallow.call(selected, (true,)).unwrap(), 73);
    assert_eq!(shallow.call(selected, (false,)).unwrap(), 19);
    let before = actor.jit_entries();
    assert_eq!(actor.call(selected, (false,)).unwrap(), 19);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
}

#[test]
fn late_closure_publication_preserves_capture_banks_aliases_and_trap_origin() {
    const FILE: &str = "memory:///tiered-closure.kgr";
    let mut source = include_str!("../fixtures/embedding/jit/tiered-closure.kgr").to_owned();
    // A constant subscript would forward the constructor and allow a direct
    // call. Keep the dynamic load and overflow its signature predictions.
    for i in 1..=8 {
        source.push_str(&format!(
            "pub fn extra{i}() -> fn([i32], i32) -> i32 {{ |a, d| a[0] + d - {i} }}\n"
        ));
    }
    let cancel = CancellationToken::default();
    let product = compile(FILE, &source, &cancel);
    opcode_pc(&product, "selected", Opcode::ArrayGetRef);
    opcode_pc(&product, "selected", Opcode::CallClosure);
    let (backend, receive, release) = gated_backend();
    let program = core_engine(&cancel)
        .unwrap()
        .with_tiered_jit(backend)
        .unwrap()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let make = program.bind::<(), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let selected = program
        .bind::<(ArrayRoot<i32>, i32, i32, u64), i32>("selected")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let items = actor.call(make, ()).unwrap();
    for batch in 1..=2 {
        let slot = (batch - 1) as u64;
        for _ in 0..128 {
            assert_eq!(
                actor.call(selected, (&items, 0, 1, slot)).unwrap(),
                if slot == 0 { -1 } else { 5 }
            );
        }
        receive.recv_timeout(WAIT).unwrap();
        release.send(true).unwrap();
        until(|| {
            let stats = program.tiered_stats().unwrap();
            assert!(stats.first_error.is_none(), "{:?}", stats.first_error);
            stats.batches == batch
        });
        actor.start_backend_observation();
        assert_eq!(actor.call(selected, (&items, 0, 1, 1)).unwrap(), 5);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!((counts.jit, counts.interpreted), (1, 2 - batch as u64));
    }
    let before = actor.jit_entries();
    assert_eq!(actor.call(selected, (&items, 7, 3, 1)).unwrap(), 4);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
    let error = actor.call(selected, (&items, 11, 0, 1)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let site = error.location().unwrap().source().unwrap();
    assert_eq!(site.uri(), FILE);
    let span = site.span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "items[0] / d"
    );
    assert_eq!(actor.call(read, (&items,)).unwrap(), 23);
}

#[test]
fn required_entry_is_already_installed_before_the_first_call() {
    let cancel = CancellationToken::default();
    let engine = with_tiered_jit(core_engine(&cancel).unwrap().require_jit_entry()).unwrap();
    let program = engine.link(compile(URI, BEFORE, &cancel), &cancel).unwrap();
    assert!(program.native_code_bytes() > 0);
    assert!(program.tiered_stats().is_none());
    let program = program.into_shared();
    let step = program.bind::<(i32, i32), i32>("step").unwrap();
    let mut actor = program.runtime(Default::default());
    let check_entry = |actor: &mut Runtime| {
        actor.start_backend_observation();
        assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
        let seen = actor.take_backend_observation().unwrap();
        assert!(seen.jit > 0 && seen.interpreted == 0, "{seen:?}");
    };
    check_entry(&mut actor);
    assert_eq!(actor.call(step, (7, 2)).unwrap(), 9);

    // Only main requires a native entry. Cross the optional operation budget on both patches.
    let changed = compile(
        URI,
        include_str!("../fixtures/embedding/jit/required-entry-patch.kgr"),
        &cancel,
    );
    let replace = |name| {
        opcode_pc(&changed, name, Opcode::FormatBuiltin);
        let mut body = changed
            .function(function_ref(&changed, name))
            .unwrap()
            .clone();
        body.debug = Default::default();
        let trap = encode(Opcode::Trap, Operands::None).unwrap();
        body.words.extend(trap.as_words().repeat(131_072));
        let owner = body.identity.module().clone();
        let mut part = Part::new(owner.clone());
        let product = changed.program();
        part.module.constants = product.modules[product.root.index()].constants.clone();
        let patch = Patch {
            modules: vec![part],
            functions: vec![Function::Replace(body)],
            ..Default::default()
        };
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        base.prepare_bytes(&bytes, &HashSet::from([owner]), &cancel)
    };
    program.publish(replace("step").unwrap()).unwrap();
    let before = actor.jit_entries();
    assert_eq!(actor.call(step, (7, 2)).unwrap(), 5);
    assert_eq!(actor.jit_entries(), before);
    check_entry(&mut actor);
    let Err(error) = replace("main") else {
        panic!("an interpreted replacement for the required entry was accepted")
    };
    assert!(
        matches!(
            error,
            PatchError::Link(LinkError::Jit(JitPreparationError::UnsupportedEntry(
                EntryRejection::Projection {
                    reason: Rejection::Budget("operations"),
                    ..
                }
            )))
        ),
        "{error:?}"
    );
    check_entry(&mut actor);
    assert_eq!(actor.call(step, (7, 2)).unwrap(), 5);
}

#[test]
fn retained_dispatch_reports_the_actual_child_trap_after_an_unrelated_edit() {
    const FILE: &str = "memory:///retained-dispatch.kgr";
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/retained-dispatch.kgr");
    let cancel = CancellationToken::default();
    for jit in [false, true] {
        let input = compile(FILE, SOURCE, &cancel);
        let program = if jit {
            link_jit(input, &cancel)
        } else {
            core_engine(&cancel).unwrap().link(input, &cancel).unwrap()
        }
        .into_shared();
        let save = program.bind::<(i32,), ()>("save").unwrap();
        let invoke = program.bind::<(), i32>("invoke").unwrap();
        let mut actor = program.runtime(Default::default());
        actor.call(save, (0,)).unwrap();
        let changed = compile(FILE, &SOURCE.replace("41", "42"), &cancel);
        let (patch, owners) = replacement(
            changed.program(),
            function_ref(&changed, "version").index(),
            &cancel,
        );
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        program
            .publish(base.prepare_bytes(&bytes, &owners, &cancel).unwrap())
            .unwrap();
        let before = actor.jit_entries();
        let error = actor.call(invoke, ()).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(actor.jit_entries() > before, jit);
        let at = error.location().unwrap();
        assert_eq!(at.epoch(), 0);
        let source = at.source().unwrap();
        assert_eq!(source.uri(), FILE);
        let span = source.span();
        assert_eq!(&SOURCE[span.start as usize..span.end as usize], "14 / x");
    }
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
        let next = compile(FILE, source, &cancel);
        let mut helper = next
            .function(function_ref(&next, "helper"))
            .unwrap()
            .clone();
        helper.debug = Default::default();
        let owner = helper.identity.module().clone();
        let mut part = Part::new(owner.clone());
        let module = &next.program().modules[next.program().root.index()];
        part.module.constants = module.constants.clone();
        part.cell_refs = module
            .statics
            .iter()
            .map(|cell| Directory::cell_key(&cell.contract.declaration, &cell.arguments).unwrap())
            .collect();
        let patch = Patch {
            modules: vec![part],
            functions: vec![Function::Replace(helper)],
            ..Patch::default()
        };
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let update = base
            .prepare_bytes(&bytes, &HashSet::from([owner]), &cancel)
            .unwrap();
        program.publish(update).unwrap();
    };
    release.send(true).unwrap();
    install(NEW);
    receive.recv_timeout(WAIT).unwrap();
    // The old body keeps 7 + 10. Rebind both the new helper (i + 2)
    // and the unchanged offset (2 * i) from the initial eager image.
    let mut run = || {
        // Cold slot calls and the warmed expansion both stay in machine
        // code. Observation sees only invoke and the saved closure.
        actor.start_backend_observation();
        let before = actor.jit_entries();
        assert_eq!(actor.call(invoke, (4, 0)).unwrap(), 43);
        let seen = actor.take_backend_observation().unwrap();
        assert_eq!((seen.jit, seen.interpreted, seen.aot), (2, 0, 0));
        actor.jit_entries() - before
    };
    assert_eq!(run(), counted_entries(2, 10));
    until(|| {
        assert_eq!(run(), counted_entries(2, 10));
        receive.try_recv().is_ok()
    });
    // The unchanged invoke may also lose a guarded private call to the
    // saved loop. Without physical counts we cannot tell which job has
    // finished. Neither may consume a permit for the next eager patch.
    drop(release);
    // With physical accounting enabled, eight surviving calls cannot
    // look like the two public entries of the expanded loop.
    until(|| run() == 2);
    let failure = actor.call(invoke, (1, i32::MAX - 1)).unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::ScriptTrap);
    let site = failure.location().unwrap();
    assert_eq!(site.epoch(), 1);
    assert_eq!(site.function().declaration.name(), Some("helper"));

    // Returning to the first source gives the actor a new, effectful
    // implementation. The published expansion must no longer be selected.
    install(OLD);
    for _ in 0..16 {
        assert_eq!(actor.call(invoke, (4, 0)).unwrap(), 39);
    }
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(3));

    // Declining the effectful target must not disable its successor.
    install(NEW);
    until(|| {
        let before = actor.jit_entries();
        assert_eq!(actor.call(invoke, (4, 0)).unwrap(), 43);
        actor.jit_entries() - before == 2
    });
}

#[test]
fn retained_loop_recovers_cross_module_expansion_after_replacement() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/retained-score.kgr");
    let cancel = CancellationToken::default();
    let original = compile(URI, SOURCE, &cancel);
    let program = link_jit(original, &cancel).into_shared();
    let direct = program.bind::<(i32,), i32>("direct").unwrap();
    let save = program.bind::<(i32,), ()>("save").unwrap();
    let invoke = program.bind::<(i32,), i32>("invoke").unwrap();
    let version = program.bind::<(bool,), i32>("version").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.call(save, (7,)).unwrap();

    // A nested closure's trap belongs to its own body. Obtain the exact
    // source location from the public path before retaining the caller.
    let mut nested = program.runtime(Default::default());
    let division = program.bind::<(i32,), ()>("save_division").unwrap();
    nested.call(division, (42,)).unwrap();
    nested.set_public_jit_entries(true);
    let oracle = nested.call(invoke, (0,)).unwrap_err();
    nested.set_public_jit_entries(false);
    let at = oracle.location().unwrap();

    // Publish the unrelated edit and the real dependency separately.
    let edited = SOURCE.replace("41", "42").replace("i + 1", "i + 2");
    let next = compile(URI, &edited, &cancel);
    let install = |name: &str, input: &VerifiedCompactProgram| {
        let product = input.program();
        let index = product
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap();
        let (patch, owners) = replacement(product, index, &cancel);
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        program
            .publish(base.prepare_bytes(&bytes, &owners, &cancel).unwrap())
            .unwrap();
    };

    for (edit, tag, increment) in [
        (None, 41, 1),
        (Some("version"), 42, 1),
        (Some("score"), 42, 2),
    ] {
        if let Some(name) = edit {
            install(name, &next);
        }
        assert_eq!(actor.call(version, (true,)).unwrap(), tag);
        let error = nested.call(invoke, (0,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        let site = error.location().unwrap();
        assert_eq!((site.image_id(), site.epoch()), (at.image_id(), at.epoch()));
        assert_eq!(
            (site.function(), site.word_pc()),
            (at.function(), at.word_pc())
        );
        assert_eq!(nested.call(invoke, (2,)).unwrap(), 21);
        for n in [16, 64, 256] {
            let expected = 7 + n * (n - 1) / 2 + n * increment;
            actor.start_backend_observation();
            let before = actor.jit_entries();
            assert_eq!(actor.call(invoke, (n,)).unwrap(), expected);
            let seen = actor.take_backend_observation().unwrap();
            assert_eq!((seen.interpreted, seen.aot), (0, 0));
            // The expanded loop is terminal. An unrelated adoption must
            // preserve both its private entry and the eliminated calls.
            if increment == 1 {
                assert_eq!(seen.jit, 1);
                assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
            } else {
                // A new scoring rule must take effect even in the old loop.
                // The worker may finish while we check the public route.
                assert!((2..=n as u64 + 2).contains(&seen.jit));
                actor.set_public_jit_entries(true);
                actor.start_backend_observation();
                assert_eq!(actor.call(invoke, (n,)).unwrap(), expected);
                let public = actor.take_backend_observation().unwrap();
                actor.set_public_jit_entries(false);
                assert_eq!(
                    (public.jit, public.interpreted, public.aot),
                    (n as u64 + 2, 0, 0)
                );
            }
        }
    }

    // Both loops need the returned object to disappear during expansion.
    // Once warm, no public or private per-iteration calls may remain.
    for increment in [2, 1] {
        if increment == 1 {
            // The intervening callee has a nested call, so the exact
            // loop must decline without losing its next pure target.
            let nested = SOURCE.replace("i + 1", "fixed(i).points + 3");
            install("score", &compile(URI, &nested, &cancel));
            for _ in 0..32 {
                assert_eq!(actor.call(direct, (64,)).unwrap(), 2016 + 64 * 3);
            }
            install("score", &compile(URI, SOURCE, &cancel));
        }
        for (handle, bias, entries) in [(invoke, 7, 2), (direct, 0, 1)] {
            until(|| {
                let before = actor.jit_entries();
                actor.start_backend_observation();
                assert_eq!(
                    actor.call(handle, (64,)).unwrap(),
                    bias + 2016 + 64 * increment
                );
                let seen = actor.take_backend_observation().unwrap();
                assert_eq!((seen.interpreted, seen.aot), (0, 0));
                seen.jit == entries && actor.jit_entries() - before == entries
            });
        }
    }

    // The active loop calls through a non-leaf. Its unchanged sibling
    // returns a managed object and cannot be supplied by the leaf table.
    let rows = program.bind::<(i32,), i32>("rows").unwrap();
    let mut other = program.runtime(Default::default());
    for bonus in [5, 3] {
        let source = SOURCE.replace("        3\n", &format!("        {bonus}\n"));
        install("bonus", &compile(URI, &source, &cancel));
        let expected = 2016 + 64 * bonus;
        until(|| {
            actor.start_backend_observation();
            assert_eq!(actor.call(rows, (64,)).unwrap(), expected);
            let seen = actor.take_backend_observation().unwrap();
            assert_eq!((seen.interpreted, seen.aot), (0, 0));
            seen.jit == 1
        });
        other.start_backend_observation();
        assert_eq!(other.call(rows, (64,)).unwrap(), expected);
        assert_eq!(other.take_backend_observation().unwrap().jit, 1);
    }
}

#[test]
fn unrelated_publication_preserves_interpreter_frame_admission() {
    let cancel = CancellationToken::default();
    let product = compile(
        "memory:///mixed-tier.kgr",
        include_str!("../fixtures/embedding/jit/mixed-tier.kgr"),
        &cancel,
    );
    let cases = [("direct", 42), ("indirect", 41), ("captured", 43)];
    let limits = cases.map(|(name, _)| scratch_for(&product, &[name]));
    #[cfg(feature = "stdlib")]
    let host = unused_host_engine(&cancel)
        .link(
            VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    let (backend, receive, release) = gated_backend();
    let program = core_engine(&cancel)
        .unwrap()
        .with_tiered_jit(backend)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let mut warm = program.runtime(Default::default());
    let mut publish = |name, expected, count| {
        let root = program.bind::<(i32,), i32>(name).unwrap();
        for _ in 0..80 {
            assert_eq!(warm.call(root, (41,)).unwrap(), expected);
        }
        receive.recv_timeout(WAIT).unwrap();
        release.send(true).unwrap();
        until(|| program.tiered_stats().unwrap().entries == count);
    };
    // A VM caller always admits its callee, including after publishing
    // unrelated native code. Only installing helper changes the route.
    let check = |program: &Program| {
        for ((name, expected), limit) in cases.into_iter().zip(limits) {
            let root = program.bind::<(i32,), i32>(name).unwrap();
            let mut shallow = program.runtime(limit);
            let denial = shallow.call(root, (41,)).unwrap_err();
            assert_eq!(denial.kind(), RuntimeErrorKind::StackOverflow, "{name}");
            assert_eq!(
                denial.location().unwrap().function().declaration.name(),
                Some(name)
            );
            let mut actor = program.runtime(Default::default());
            actor.start_backend_observation();
            assert_eq!(actor.call(root, (41,)).unwrap(), expected);
            let seen = actor.take_backend_observation().unwrap();
            assert_eq!((seen.interpreted, seen.jit, seen.aot), (2, 0, 0), "{name}");
        }
    };
    check(&program);
    #[cfg(feature = "stdlib")]
    check(&host);
    publish("unrelated", 40, 1);
    check(&program);
    publish("helper", 42, 2);
    let direct = program.bind::<(i32,), i32>("direct").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call(direct, (41,)).unwrap(), 42);
    assert_eq!(actor.jit_entries(), 1);
}

#[test]
fn unrelated_batches_survive_a_patch_on_the_same_page_or_a_shared_worker() {
    // Fill the queue with independent roots. The distinct results catch
    // misrouting even though every compilation has local index zero.
    const NEIGHBORS: usize = 8;
    let source: String = (0..=NEIGHBORS)
        .map(|i| format!("pub fn value{i}() -> i32 {{ {i} }}\n"))
        .collect();
    let cancel = CancellationToken::default();
    let initial = compile(URI, &source, &cancel);
    let changed = compile(URI, &source.replace("{ 0 }", "{ 42 }"), &cancel);
    let (patch, owners) = replacement(
        changed.program(),
        function_ref(&changed, "value0").index(),
        &cancel,
    );
    for same in [true, false] {
        let (backend, receive, release) = gated_backend();
        let engine = core_engine(&cancel)
            .unwrap()
            .with_tiered_jit(backend)
            .unwrap();
        let link = || {
            let input = VerifiedCompactProgram::new(initial.program().clone(), &cancel).unwrap();
            engine.link(input, &cancel).unwrap().into_shared()
        };
        let program = link();
        let busy = if same { program.clone() } else { link() };
        let target = program.bind::<(), i32>("value0").unwrap();
        let mut actor = program.runtime(Default::default());
        for _ in 0..80 {
            assert_eq!(actor.call(target, ()).unwrap(), 0);
        }
        receive.recv_timeout(WAIT).unwrap();
        release.send(true).unwrap();
        until(|| program.tiered_stats().unwrap().entries == 1);

        let mut worker_actor = busy.runtime(Default::default());
        let neighbors: Vec<_> = (1..=NEIGHBORS)
            .map(|i| busy.bind::<(), i32>(&format!("value{i}")).unwrap())
            .collect();
        for (i, &neighbor) in neighbors.iter().enumerate() {
            for _ in 0..80 {
                assert_eq!(worker_actor.call(neighbor, ()).unwrap(), i as i32 + 1);
            }
        }
        receive.recv_timeout(WAIT).unwrap();
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let update = base.prepare_bytes(&bytes, &owners, &cancel).unwrap();
        // Half the jobs finish after preparation. The next one has selected
        // its input before commit. Only the other installation can still
        // accept that result. Jobs behind it select after the commit.
        for _ in 0..NEIGHBORS / 2 {
            release.send(true).unwrap();
            receive.recv_timeout(WAIT).unwrap();
            assert_eq!(actor.call(target, ()).unwrap(), 0);
        }
        program.publish(update).unwrap();
        let kept = if same { NEIGHBORS / 2 } else { 0 };
        assert_eq!(program.tiered_stats().unwrap().entries, kept);
        for _ in NEIGHBORS / 2..NEIGHBORS {
            release.send(true).unwrap();
        }
        for _ in NEIGHBORS / 2 + 1..NEIGHBORS {
            receive.recv_timeout(WAIT).unwrap();
        }
        if same {
            until(|| busy.tiered_stats().unwrap().entries == NEIGHBORS - 1);
            // Priority ties need not select a particular fifth root.
            let mut missing = None;
            for (i, &neighbor) in neighbors.iter().enumerate() {
                let before = worker_actor.jit_entries();
                assert_eq!(worker_actor.call(neighbor, ()).unwrap(), i as i32 + 1);
                if worker_actor.jit_entries() == before {
                    assert!(missing.replace(i).is_none());
                }
            }
            let i = missing.expect("only the in-flight result is discarded");
            let before = worker_actor.jit_entries();
            until(|| {
                assert_eq!(worker_actor.call(neighbors[i], ()).unwrap(), i as i32 + 1);
                assert_eq!(worker_actor.jit_entries(), before);
                receive.try_recv().is_ok()
            });
            release.send(true).unwrap();
        }
        until(|| busy.tiered_stats().unwrap().entries == NEIGHBORS);
        assert!(busy.tiered_stats().unwrap().first_error.is_none());
        assert_eq!(actor.call(target, ()).unwrap(), 42);
        let before = worker_actor.jit_entries();
        for (i, &neighbor) in neighbors.iter().enumerate() {
            assert_eq!(worker_actor.call(neighbor, ()).unwrap(), i as i32 + 1);
        }
        assert_eq!(worker_actor.jit_entries() - before, NEIGHBORS as u64);
        if !same {
            assert_eq!(program.tiered_stats().unwrap().entries, 0);
            let original = busy.bind::<(), i32>("value0").unwrap();
            assert_eq!(worker_actor.call(original, ()).unwrap(), 0);
        }
        assert!(receive.try_recv().is_err());
    }
}

#[test]
fn patch_and_compilation_publish_in_either_order_without_losing_a_neighbor() {
    const INITIAL: &str = include_str!("../fixtures/compact-jit-patch.kgr");
    let cancel = CancellationToken::default();
    let changed = compile(URI, &INITIAL.replace("    9", "    40"), &cancel);
    let mut damage = changed
        .function(function_ref(&changed, "damage"))
        .unwrap()
        .clone();
    damage.debug = Default::default();
    let owner = damage.identity.module().clone();
    let patch = Patch {
        modules: vec![Part::new(owner.clone())],
        functions: vec![Function::Replace(damage)],
        ..Default::default()
    };
    for batch_first in [true, false] {
        let (backend, receive, release) = gated_backend();
        let program = core_engine(&cancel)
            .unwrap()
            .with_tiered_jit(backend)
            .unwrap()
            .link(compile(URI, INITIAL, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let tick = program.bind::<(), i32>("tick").unwrap();
        let heal = program.bind::<(), i32>("heal").unwrap();
        let mut actor = program.runtime(Default::default());
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let update = base
            .prepare_bytes(&bytes, &HashSet::from([owner.clone()]), &cancel)
            .unwrap();
        for _ in 0..80 {
            assert_eq!(actor.call(heal, ()).unwrap(), 17);
        }
        receive.recv_timeout(WAIT).unwrap();
        release.send(true).unwrap();
        until(|| program.tiered_stats().unwrap().entries == 1);
        for _ in 0..80 {
            assert_eq!(actor.call(tick, ()).unwrap(), 11);
        }
        receive.recv_timeout(WAIT).unwrap();
        // Calls can independently sample apply and damage. Drain jobs
        // until tick itself enters without a single child transfer.
        let native_tick = |actor: &mut Runtime, expected| {
            actor.start_backend_observation();
            let before = actor.jit_entries();
            assert_eq!(actor.call(tick, ()).unwrap(), expected);
            let seen = actor.take_backend_observation().unwrap();
            (seen.interpreted, seen.jit, actor.jit_entries() - before) == (0, 1, 1)
        };
        if batch_first {
            release.send(true).unwrap();
            until(|| {
                if receive.try_recv().is_ok() {
                    release.send(true).unwrap();
                }
                native_tick(&mut actor, 11)
            });
        }
        program.publish(update).unwrap();
        if !batch_first {
            release.send(true).unwrap();
        }
        let before = actor.jit_entries();
        assert_eq!(actor.call(heal, ()).unwrap(), 17);
        assert_eq!(actor.jit_entries(), before + 1);
        // No in-flight result may reinstall the old shortcut. Every call
        // during recovery must observe the replacement.
        until(|| {
            if receive.try_recv().is_ok() {
                release.send(true).unwrap();
            }
            native_tick(&mut actor, 42)
        });
        assert!(native_tick(&mut actor, 42));
        assert!(program.tiered_stats().unwrap().first_error.is_none());
    }
}

#[test]
fn fixed_and_live_actors_keep_interface_closures_and_parked_or_cold_futures() {
    const SOURCE: &str = concat!(
        include_str!("../../../kagari-runtime/tests/fixtures/compact-kernel-async-reload.kgr"),
        "\n",
        include_str!("../../../kagari-runtime/tests/fixtures/compact-kernel-interfaces.kgr"),
        "\n",
        include_str!("../fixtures/embedding/jit/live-views.kgr"),
    );
    let cancel = CancellationToken::default();
    for jit in [false, true] {
        let builder = Engine::builder();
        let engine = if jit { builder.with_jit() } else { builder }
            .build()
            .unwrap();
        let program = engine.compile(SOURCE).unwrap();
        let remember = program.bind::<(), ()>("remember").unwrap();
        let saved = program.bind::<(), i32>("read_saved").unwrap();
        let delayed = program
            .bind_async::<(FutureRoot<i32>, bool), i32>("delayed")
            .unwrap();
        let consume = program
            .bind_async::<(FutureRoot<i32>,), i32>("await_old")
            .unwrap();
        let mut pinned = program.fixed_actor();
        let mut first = program.actor();
        let mut second = program.actor();
        let check = |actor: &mut Runtime, value| {
            actor.start_backend_observation();
            let count = actor.jit_entries();
            assert_eq!(actor.call(saved, ()).unwrap(), value);
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(actor.jit_entries() > count, jit);
            // Backend observation counts public transfers. The SDK can
            // additionally count private machine calls.
            assert_eq!(counts.jit > 0, jit);
            assert!(counts.jit <= actor.jit_entries() - count);
            assert_eq!(counts.interpreted == 0, jit, "{counts:?}");
        };
        for actor in [&mut pinned, &mut first, &mut second] {
            actor.call(remember, ()).unwrap();
            check(actor, 52);
        }
        let (wait, done) = first.pending::<i32>().unwrap();
        let task = first.submit(delayed, (&wait, false)).unwrap();
        assert_eq!(first.drive_ready().unwrap(), DriveStatus::Waiting);
        let (later, reply) = second.pending::<i32>().unwrap();
        let cold = second
            .create_future(delayed, (&later, true), &cancel)
            .unwrap();
        for delta in [20, 25, 30] {
            let next = SOURCE
                .replace("self.value * 10", "self.value * 100")
                .replace("self.value * 2", "self.value * 3")
                .replace("value + 10", &format!("value + {delta}"))
                .replace("helper(value) + 100", "helper(value) + 300")
                .replace(
                    "|add: i32, other: Counter| view.read",
                    "|add: i32, other: Counter| 1 + view.read",
                );
            program.reload_source(&next).unwrap();
        }
        check(&mut pinned, 52);
        check(&mut first, 325);
        check(&mut second, 325);
        done.complete(5).unwrap();
        assert_eq!(first.drive_ready().unwrap(), DriveStatus::Idle);
        assert_eq!(task.outcome().unwrap().result().unwrap(), 135);
        let late = second.submit(consume, (&cold,)).unwrap();
        reply.complete(5).unwrap();
        assert_eq!(second.drive_ready().unwrap(), DriveStatus::Idle);
        let outcome = late.outcome().unwrap();
        let error = outcome.result().unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.location().unwrap().epoch(), 0);
        assert!(error.to_string().contains("integer overflow"), "{error}");
        let span = error.location().unwrap().source().unwrap().span();
        assert_eq!(
            &SOURCE[span.start as usize..span.end as usize],
            "selected + 2147483513"
        );
        first.call(remember, ()).unwrap();
        check(&mut first, 326);
        check(&mut second, 325);
    }
}

#[test]
fn a_loop_keeps_its_call_plan_when_the_leaf_warms_first_or_last() {
    let cancel = CancellationToken::default();
    for repeats in [0usize, 300] {
        // The large checked chain exceeds inline growth but still fits a
        // private call. The empty loop lets only its caller become hot.
        let input = |offset, start| {
            let source = format!(
                "use core::cmp::PartialOrd;
                 pub fn leaf(x: i32) -> i32 {{
                     var y = x;
                     {}
                     y + {offset}
                 }}
                 pub fn sum(n: i32) -> i32 {{
                     var i = 0;
                     var total = {start};
                     while i < n {{ total += leaf(i); i += 1; }}
                     total
                 }}",
                "y += x;\n".repeat(repeats)
            );
            stripped(compile(URI, &source, &cancel), &cancel)
        };
        let old = input(1, 0);
        let new = input(2, 7);
        let (leaf_patch, owners) =
            replacement(new.program(), function_ref(&new, "leaf").index(), &cancel);
        let (caller_patch, _) =
            replacement(new.program(), function_ref(&new, "sum").index(), &cancel);
        let scale = repeats as i32 + 1;
        let physical = counted_entries(1, if repeats == 0 { 1 } else { 5 });
        for (native, tiered, leaf_first) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, true, true),
        ] {
            let product = VerifiedCompactProgram::new(old.program().clone(), &cancel).unwrap();
            let program = if tiered {
                with_tiered_jit(core_engine(&cancel).unwrap())
                    .unwrap()
                    .link(product, &cancel)
                    .unwrap()
            } else if native {
                link_jit(product, &cancel)
            } else {
                core_engine(&cancel)
                    .unwrap()
                    .link(product, &cancel)
                    .unwrap()
            }
            .into_shared();
            let sum = program.bind::<(i32,), i32>("sum").unwrap();
            let leaf = program.bind::<(i32,), i32>("leaf").unwrap();
            let mut actor = program.runtime(Default::default());
            let probe =
                |actor: &mut Runtime, handle: TypedFunc<(i32,), i32>, arg: i32, expected: i32| {
                    actor.start_backend_observation();
                    let before = actor.jit_entries();
                    assert_eq!(actor.call(handle, (arg,)).unwrap(), expected);
                    let seen = actor.take_backend_observation().unwrap();
                    assert_eq!(seen.aot, 0);
                    (seen.interpreted, seen.jit, actor.jit_entries() - before)
                };
            let warm_leaf = |actor: &mut Runtime| {
                until(|| probe(actor, leaf, 3, 3 * scale + 1) == (0, 1, 1));
            };
            if tiered {
                if leaf_first {
                    warm_leaf(&mut actor);
                }
                until(|| probe(&mut actor, sum, 0, 0) == (0, 1, 1));
            }
            let route = if native { (0, 1, physical) } else { (5, 0, 0) };
            assert_eq!(probe(&mut actor, sum, 4, 6 * scale + 4), route);
            if tiered && !leaf_first {
                // A private copy in the caller cannot make this entry public.
                assert_eq!(probe(&mut actor, leaf, 3, 3 * scale + 1), (1, 0, 0));
                warm_leaf(&mut actor);
                assert_eq!(probe(&mut actor, sum, 4, 6 * scale + 4), route);
            }
            let publish = |patch: &Patch| {
                let base = program.patch_base();
                let bytes = patch
                    .encode(base.directory().unwrap().predecessor(), &cancel)
                    .unwrap();
                program
                    .publish(base.prepare_bytes(&bytes, &owners, &cancel).unwrap())
                    .unwrap();
            };
            // Import the old leaf into a new caller without replacing its entry.
            publish(&caller_patch);
            if native {
                assert_eq!(probe(&mut actor, leaf, 3, 3 * scale + 1), (0, 1, 1));
            }
            until(|| probe(&mut actor, sum, 4, 6 * scale + 11) == route);
            // The old leaf must disappear from both direct and private routes.
            publish(&leaf_patch);
            let first = probe(&mut actor, leaf, 3, 3 * scale + 2);
            assert_eq!(
                first,
                if native && !tiered {
                    (0, 1, 1)
                } else {
                    (1, 0, 0)
                }
            );
            until(|| probe(&mut actor, sum, 4, 6 * scale + 15) == route);
            let mut other = program.runtime(Default::default());
            assert_eq!(probe(&mut other, sum, 4, 6 * scale + 15), route);
            if tiered {
                assert!(program.tiered_stats().unwrap().first_error.is_none());
            }
        }
    }
}
