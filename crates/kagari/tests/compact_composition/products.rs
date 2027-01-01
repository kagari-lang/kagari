//! Exercise real standard-library calls from independently loaded products.
use super::{
    enum_storage::mismatch,
    stripped::{build, engines, load, standard_editor},
};
use kagari::engine::source::{ArtifactOptions, SourceSession, export, prepare};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{
    patch::{Error as BytecodeError, Part, Patch},
    program::{CompactProgram, contract::Shape},
    verify::{Rule, VerifyError, groups::Action},
    word::{Opcode, Operands},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION, declarations::native::BufferMethod, heap::ArrayKind,
    ids::FunctionRef,
};
use kagari_runtime::{
    compact::{
        ArrayRoot, DriveStatus, FutureRoot, Program, Runtime, RuntimeLimits, SharedProgram,
        gc_stress::Schedule, patch::Error as PatchError,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use std::{array, collections::HashSet, num::NonZeroU64};

#[test]
fn unit_constructors_preserve_identity_and_callable_evaluation() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///unit-structs.kgr",
            include_str!("../fixtures/measurements/unit-structs.kgr"),
        ))
        .unwrap();
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let artifact = export(&checked, Default::default()).unwrap();
        let bytes = artifact.to_bytes(&cancel).unwrap();
        for input in [artifact.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            let check = program.bind::<(), i32>("check").unwrap();
            let mut runtime = program.runtime(RuntimeLimits::default());
            runtime.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
            runtime.start_backend_observation();
            assert_eq!(runtime.call(check, ()).unwrap(), 42);
            let calls = runtime.take_backend_observation().unwrap();
            assert_eq!(calls.jit > 0, jit);
            assert_eq!(calls.interpreted > 0, !jit);
            assert!(runtime.gc_stress_statistics().unwrap().completed > 0);
        }
    }
}

#[test]
fn value_product_operations_preserve_snapshots_across_calls_and_growth() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let compile = |source: &str| {
        build(&session, "memory://products.kgr", source)
            .to_bytes(&cancel)
            .unwrap()
    };
    let order = compile(include_str!(
        "../../../kagari-compiler/tests/fixtures/value-replacement.kgr"
    ));
    let products = compile(include_str!("../fixtures/measurements/value-products.kgr"));
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let order = engine.link(load(&order, &cancel), &cancel).unwrap();
        let mut runtime = order.runtime(RuntimeLimits::default());
        assert_eq!(
            runtime
                .call_with_cancel(order.bind::<(), i32>("main").unwrap(), (), &cancel)
                .unwrap(),
            42
        );

        let program = engine.link(load(&products, &cancel), &cancel).unwrap();
        let mut runtime = program.runtime(RuntimeLimits::default());
        let updates = program.bind::<(u64,), u64>("updates").unwrap();
        let storage = program.bind::<(u64,), u64>("storage").unwrap();
        for n in [0, 1, 128, 1024] {
            let result = runtime.call_with_cancel(updates, (n,), &cancel).unwrap();
            assert_eq!(result, 125 + 14 * n);
        }
        let advance = program.bind::<(u64,), i32>("advance").unwrap();
        for n in [0u64, 1, 128, 1024] {
            let result = runtime.call(advance, (n,)).unwrap();
            assert_eq!(result, 4 + 4 * n as i32);
        }
        for n in [128, 256] {
            let result = runtime.call_with_cancel(storage, (n,), &cancel).unwrap();
            // Swap the last particle with the inserted sentinel before removing it.
            assert_eq!(result, 21 * n + n * (n - 1) / 2);
        }

        assert_eq!(runtime.jit_entries() > 0, jit);
        let tail = program.bind::<(u64,), i32>("tail").unwrap();
        assert_eq!(
            runtime.call(tail, (2,)).unwrap_err().kind(),
            RuntimeErrorKind::IndexOutOfBounds
        );
        assert_eq!(runtime.call(tail, (1,)).unwrap(), 42);
        let generate = program.bind::<(u64,), u64>("generate").unwrap();
        assert_eq!(runtime.call(generate, (0,)).unwrap(), 0);
        assert_eq!(
            runtime.call(generate, (3,)).unwrap_err().kind(),
            RuntimeErrorKind::IndexOutOfBounds
        );
        assert_eq!(runtime.call(generate, (0,)).unwrap(), 1);

        let packed = program.bind::<(u64,), bool>("packed").unwrap();
        runtime.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        runtime.start_backend_observation();
        assert!(runtime.call(packed, (1,)).unwrap());
        assert_eq!(runtime.take_backend_observation().unwrap().jit > 0, jit);
        assert!(runtime.gc_stress_statistics().unwrap().completed > 0);

        let saved = program.bind::<(), i32>("saved").unwrap();
        let reserve = program.bind::<(u64,), u64>("reserve").unwrap();
        let mut small = program.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        assert_eq!(small.call(saved, ()).unwrap(), 42);
        let capacity = small.call(reserve, (0,)).unwrap();
        assert_eq!(
            small.call(reserve, (8192,)).unwrap_err().kind(),
            RuntimeErrorKind::ResourceLimitExceeded
        );
        assert_eq!(small.call(reserve, (0,)).unwrap(), capacity);
        assert_eq!(small.call(saved, ()).unwrap(), 42);
    }
}

#[test]
fn buffer_fill_preserves_ranges_layouts_and_sharing() {
    let cancel = CancellationToken::default();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new(
            "memory:///compact-buffer-fill.kgr",
            include_str!("../fixtures/compact-buffer-fill.kgr"),
        ))
        .unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    // A static load keeps the Wide carrier managed in native code. Four scalar
    // words likewise keep Record out of both backends' component windows.
    let (parts, ()) = load(&bytes, &cancel)
        .prepare_for_link(true, true, &Default::default(), &cancel, |_| {
            Ok::<_, Cancelled>(())
        })
        .unwrap();
    let fill_site = |name: &str| {
        let i = parts
            .program
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap();
        let imports = &parts.program.modules[parts.owners[i].index()].native_imports;
        let (ordinal, op, item) = parts.decoded[i]
            .iter()
            .enumerate()
            .find_map(|(n, op)| {
                let Operands::CallNative { import, .. } = op.operands else {
                    return None;
                };
                let native = &imports[import as usize];
                (BufferMethod::for_id(&native.instance.declaration) == Some(BufferMethod::Fill))
                    .then(|| (n, op, native.signature.params.last().unwrap()))
            })
            .unwrap_or_else(|| panic!("missing Buffer.fill in {name}"));
        let groups = parts.groups.get(&FunctionRef::new(i));
        let action = groups.and_then(|g| g.action(ordinal));
        let grouped = matches!(action, Some(Action::BufferGroup { .. }));
        (
            parts.storage_layouts.array(item).physical(),
            grouped,
            op.start_pc,
        )
    };
    assert_eq!(fill_site("from_repeat").0, ArrayKind::Ref);
    let (packed, wide) = if cfg!(target_pointer_width = "64") {
        (ArrayKind::U8, ArrayKind::Wide)
    } else {
        (ArrayKind::Ref, ArrayKind::Ref)
    };
    assert_eq!(fill_site("packed").0, packed);
    let cases = [
        ("fill_words", "word_at", ArrayKind::U64, false),
        ("fill_wide", "wide_at", wide, wide == ArrayKind::Wide),
        ("fill_saved", "wide_at", wide, false),
        ("fill_rows", "row_at", ArrayKind::Product, true),
        ("fill_records", "record_at", ArrayKind::Product, false),
    ]
    .map(|(name, read, kind, grouped)| {
        let (actual, split, pc) = fill_site(name);
        assert_eq!((actual, split), (kind, grouped), "{name}");
        (name, read, pc)
    });
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        for input in [
            prepare(&checked, &ArtifactOptions::default().lowering).unwrap(),
            load(&bytes, &cancel),
        ] {
            let program = engine.link(input, &cancel).unwrap();
            let mut actor = program.runtime(Default::default());
            for (name, reader, pc) in cases {
                let fill = program.bind::<(u64, u64, u64), ()>(name).unwrap();
                let read = program.bind::<(u64,), u64>(reader).unwrap();
                let snapshot = |actor: &mut Runtime| -> [u64; 4] {
                    array::from_fn(|i| actor.call(read, (i as u64,)).unwrap())
                };
                actor.call(fill, (0, 4, 7)).unwrap();
                assert_eq!(snapshot(&mut actor), [7; 4], "{name}");
                actor.call(fill, (3, 1, 0)).unwrap();
                actor.start_backend_observation();
                actor.call(fill, (1, 2, u64::MAX)).unwrap();
                let calls = actor.take_backend_observation().unwrap();
                assert_eq!(calls.jit > 0, jit, "{name}");
                assert_eq!(calls.interpreted > 0, !jit, "{name}");
                actor.call(fill, (1, 0, 13)).unwrap();
                actor.call(fill, (4, 0, 13)).unwrap();
                // The saved path writes None; the grouped path writes Some(0).
                let last = if name == "fill_saved" { 42 } else { 0 };
                let expected = [7, u64::MAX, u64::MAX, last];
                assert_eq!(snapshot(&mut actor), expected, "{name}");
                let invalid = [u64::from(u32::MAX), 1 << 32, u64::MAX];
                for (start, count) in [(3, 2), (4, 1), (5, 0)]
                    .into_iter()
                    .chain(invalid.into_iter().flat_map(|n| [(n, 1), (1, n)]))
                {
                    let error = actor.call(fill, (start, count, 13)).unwrap_err();
                    assert_eq!(
                        error.kind(),
                        RuntimeErrorKind::IndexOutOfBounds,
                        "{name}({start}, {count})"
                    );
                    assert_eq!(error.location().unwrap().word_pc(), pc);
                    assert_eq!(snapshot(&mut actor), expected, "{name}({start}, {count})");
                }
            }

            actor.start_backend_observation();
            let units = program.bind::<(u64,), ()>("units").unwrap();
            actor.call(units, (0,)).unwrap();
            assert_eq!(
                actor.call(units, (1,)).unwrap_err().kind(),
                RuntimeErrorKind::IndexOutOfBounds
            );
            let empty = program.bind::<(u64,), ()>("empty_at").unwrap();
            actor.call(empty, (2,)).unwrap();
            assert_eq!(
                actor.call(empty, (0,)).unwrap_err().kind(),
                RuntimeErrorKind::ScriptTrap
            );
            let sample = program.bind::<(f32,), f32>("sample").unwrap();
            for bits in [0x8000_0000, 0x7fc0_0042] {
                let actual = actor.call(sample, (f32::from_bits(bits),)).unwrap();
                assert_eq!(actual.to_bits(), bits);
            }
            for name in ["packed", "shared"] {
                let check = program.bind::<(), bool>(name).unwrap();
                assert!(actor.call(check, ()).unwrap(), "{name}");
            }
            let calls = actor.take_backend_observation().unwrap();
            assert_eq!(calls.jit > 0, jit);
            assert_eq!(calls.interpreted > 0, !jit);

            check_fill_cancellation(&program, &mut actor);
        }
    }
}

fn check_fill_cancellation(program: &Program, actor: &mut Runtime) {
    // Terminal cancellation wins in both policies, but only the entry poll prevents the edit.
    let interrupt = program.bind_async::<(), i32>("interrupt").unwrap();
    let task = actor.submit(interrupt, ()).unwrap();
    let mut site = None;
    let status = actor
        .drive_observed(&mut |point| {
            if point.opcode() == Opcode::CallNative
                && point.site(0).unwrap().function.declaration.name() == Some("fill_rows")
            {
                site = point.location(0);
                task.cancel();
            }
        })
        .unwrap();
    assert_eq!(status, DriveStatus::Idle);
    let site = site.expect("missing fill_rows native call");
    let outcome = task.outcome().unwrap();
    let error = outcome.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    if EXECUTION_CANCELLATION {
        let fault = error.location().unwrap();
        assert_eq!(fault.function(), site.function());
        assert_eq!(fault.word_pc(), site.word_pc());
    }
    let read = program.bind::<(u64,), u64>("row_at").unwrap();
    let expected = if EXECUTION_CANCELLATION { u64::MAX } else { 99 };
    for index in [1, 2] {
        assert_eq!(actor.call(read, (index,)).unwrap(), expected);
    }
}

#[test]
fn value_transfers_preserve_positions_and_faults() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(
        &session,
        "memory:///value-transfers.kgr",
        include_str!("../fixtures/measurements/value-transfers.kgr"),
    )
    .to_bytes(&cancel)
    .unwrap();
    let (wrong, pc) = mismatch(
        &load(&bytes, &cancel),
        "project",
        Opcode::GetEnumPayloadRef,
        0,
        &cancel,
    );
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let project = program.bind::<(u64, bool), u64>("project").unwrap();
        let replace = program.bind::<(u64, u64), u64>("replace").unwrap();
        let snapshot = program.bind::<(), ArrayRoot<u64>>("snapshot").unwrap();
        let mut actor = program.runtime(RuntimeLimits::default());
        assert_eq!(actor.call(replace, (0, 0)).unwrap(), 127);
        actor.start_backend_observation();
        assert_eq!(actor.call(replace, (1024, 512)).unwrap(), 67199);
        let calls = actor.take_backend_observation().unwrap();
        assert_eq!(calls.jit > 0, jit);
        assert_eq!(calls.interpreted > 0, !jit);

        // Any permutation can pass the symmetric sum. Check the actual prefix
        // via the independent Buffer-to-Array copy and a host slice.
        assert_eq!(actor.call(replace, (3, 3)).unwrap(), 242);
        let values = actor.call(snapshot, ()).unwrap();
        let expected: [u64; 128] =
            array::from_fn(|i| i as u64 + u64::from(matches!(i, 0 | 37 | 74)));
        assert_eq!(actor.borrow(&values).unwrap(), expected);

        let nested = program.bind::<(u64,), i32>("nested").unwrap();
        let tagged = program.bind::<(u64,), i32>("tagged").unwrap();
        let discard = program.bind::<(u64,), i32>("discard").unwrap();
        let callback = program.bind::<(u64,), i32>("callback").unwrap();
        let mut no_heap = program.runtime(RuntimeLimits {
            max_heap_bytes: 0,
            ..Default::default()
        });
        assert_eq!(no_heap.call(project, (u64::MAX, true)).unwrap(), u64::MAX);
        assert_eq!(no_heap.call(project, (0, true)).unwrap(), 0);
        assert_eq!(no_heap.call(project, (0, false)).unwrap(), 9);
        let broken = engine.link(load(&wrong, &cancel), &cancel).unwrap();
        let read = broken.bind::<(u64, bool), u64>("project").unwrap();
        let mut probe = broken.runtime(Default::default());
        let error = probe.call(read, (42, false)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(
            error.to_string(),
            "enum payload expected variant 0, found 1"
        );
        assert_eq!(error.location().unwrap().word_pc(), pc);
        assert_eq!(probe.jit_entries() > 0, jit);
        assert_eq!(probe.call(read, (42, true)).unwrap(), 9);

        no_heap.start_backend_observation();
        assert_eq!(no_heap.call(nested, (1024,)).unwrap(), 1022);
        let calls = no_heap.take_backend_observation().unwrap();
        assert_eq!(calls.jit > 0, jit);
        assert_eq!(calls.interpreted > 0, !jit);
        for (function, n, expected) in [
            (tagged, 0, -41),
            (tagged, 1, -33),
            (discard, 127, 42),
            (callback, 0, 0),
            (callback, 128, 424),
            (callback, 1024, 3112),
        ] {
            actor.start_backend_observation();
            assert_eq!(actor.call(function, (n,)).unwrap(), expected);
            let calls = actor.take_backend_observation().unwrap();
            assert_eq!(calls.jit > 0, jit);
            assert_eq!(calls.interpreted > 0, !jit);
        }
        let interrupted = program.bind::<(u64,), u64>("interrupted").unwrap();
        assert_eq!(
            actor.call(interrupted, (5,)).unwrap_err().kind(),
            RuntimeErrorKind::ScriptPanic
        );
        assert_eq!(actor.call(interrupted, (0,)).unwrap(), 123);
        assert_eq!(actor.call(interrupted, (2,)).unwrap(), 12314);

        let publish = program.bind::<(i32,), ()>("publish").unwrap();
        let observed = program.bind::<(), i32>("observed").unwrap();
        // Only the second path needs space for a zero-capture closure.
        for (kind, max_heap_bytes) in [(1, 0), (2, 16), (3, 0)] {
            let mut limited = program.runtime(RuntimeLimits {
                max_heap_bytes,
                ..Default::default()
            });
            limited.start_backend_observation();
            assert_eq!(
                limited.call(publish, (kind,)).unwrap_err().kind(),
                RuntimeErrorKind::ResourceLimitExceeded
            );
            let calls = limited.take_backend_observation().unwrap();
            assert_eq!(calls.jit > 0, jit);
            assert_eq!(calls.interpreted > 0, !jit);
            // VM frame values need storage only at static publication. A
            // managed machine result must still fail before the inner write.
            let effect = if jit { -1 } else { kind };
            assert_eq!(limited.call(observed, ()).unwrap(), effect);
        }
        for index in [128, u64::MAX] {
            assert_eq!(
                actor.call(discard, (index,)).unwrap_err().kind(),
                RuntimeErrorKind::IndexOutOfBounds
            );
        }
        assert_eq!(actor.call(discard, (0,)).unwrap(), 42);

        let grow = program.bind::<(), ()>("grow").unwrap();
        let reserve = program.bind::<(u64,), ()>("reserve_points").unwrap();
        let check = program.bind::<(), u64>("check_points").unwrap();
        let mut tight = program.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        tight.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        tight.start_backend_observation();
        tight.call(grow, ()).unwrap();
        let calls = tight.take_backend_observation().unwrap();
        assert_eq!(calls.jit > 0, jit);
        assert_eq!(calls.interpreted > 0, !jit);
        assert!(tight.gc_stress_statistics().unwrap().completed > 0);
        assert_eq!(tight.call(check, ()).unwrap(), 256);
        assert_eq!(
            tight.call(reserve, (8192,)).unwrap_err().kind(),
            RuntimeErrorKind::ResourceLimitExceeded
        );
        assert_eq!(tight.call(check, ()).unwrap(), 256);

        let transfer = program
            .bind::<(u64, i32, u64), i32>("store_then_read")
            .unwrap();
        let release = program.bind::<(u64,), ()>("release").unwrap();
        actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        actor.start_backend_observation();
        assert_eq!(
            actor.call(transfer, (7, 49, 8)).unwrap_err().kind(),
            RuntimeErrorKind::ScriptTrap
        );
        let calls = actor.take_backend_observation().unwrap();
        assert_eq!(calls.jit > 0, jit);
        assert_eq!(calls.interpreted > 0, !jit);
        assert!(actor.gc_stress_statistics().unwrap().completed > 0);
        assert_eq!(actor.call(transfer, (8, 20, 7)).unwrap(), 42);
        assert_eq!(actor.call(transfer, (9, -1, 8)).unwrap(), 13);
        actor.call(release, (8,)).unwrap();
        assert_eq!(
            actor.call(transfer, (0, 1, 8)).unwrap_err().kind(),
            RuntimeErrorKind::ScriptTrap
        );
        assert_eq!(actor.call(transfer, (8, 25, 9)).unwrap(), -8);
        assert_eq!(
            actor.call(transfer, (8, 31, u64::MAX)).unwrap_err().kind(),
            RuntimeErrorKind::IndexOutOfBounds
        );
        assert_eq!(actor.call(transfer, (7, 0, 8)).unwrap(), 24);
    }
}

fn reject_category_change(
    program: &SharedProgram,
    input: &CompactProgram,
    cancel: &CancellationToken,
) {
    let root = &input.modules[input.root.index()];
    let mut layout = root
        .layouts
        .iter()
        .find(|row| {
            row.declaration()
                .is_some_and(|id| id.name() == Some("Point"))
        })
        .unwrap()
        .clone();
    let Shape::Structure(point) = &mut layout.shape else {
        panic!("expected a Point struct layout")
    };
    assert!(point.is_value);
    point.is_value = false;
    let mut part = Part::new(root.identity.clone());
    part.module.layouts.push(layout);
    let previous = program.patch_predecessor().unwrap();
    let bytes = Patch {
        modules: vec![part],
        ..Default::default()
    }
    .encode(previous, cancel)
    .unwrap();
    let owners = HashSet::from([root.identity.clone()]);
    let error = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, cancel)
        .err()
        .expect("a value cannot acquire identity in place");
    assert!(
        matches!(
            error,
            PatchError::Patch(BytecodeError::Verify(VerifyError::InvalidProduct {
                rule: Rule::Update,
                reason: "installed struct category change",
                ..
            }))
        ),
        "{error:?}"
    );
    assert_eq!(program.patch_predecessor(), Some(previous));
}

#[test]
fn retained_value_snapshots_call_current_methods_after_publication() {
    const SOURCE: &str = include_str!("../fixtures/embedding/value-reload.kgr");
    let cancel = CancellationToken::default();
    let original = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("memory:///value-reload.kgr", SOURCE))
        .unwrap();
    let artifact = export(&original, Default::default()).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let changed = SOURCE
        .replace("self.x + dx", "self.x + 2 * dx")
        .replace("100 + saved", "300 + saved")
        .replace("200 + saved", "400 + saved")
        .replace("x + 11, y: 3", "x + 21, y: 9")
        .replace("x + 5\n", "x + 15\n")
        .replace("offset(x), y: 7", "offset(x), y: 8")
        .replace("NAMED = Some(named);", "");
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let program = engine
            .link(load(&bytes, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let start = program.bind::<(i32,), ()>("start").unwrap();
        let read = program.bind::<(i32,), i32>("read").unwrap();
        let sample = program.bind::<(bool,), i32>("sample").unwrap();
        let advance = program.bind::<(i32,), i32>("advance").unwrap();
        let waiting = program
            .bind_async::<(FutureRoot<i32>,), i32>("waiting")
            .unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        actor.call(start, (10,)).unwrap();
        assert_eq!(actor.call(read, (4,)).unwrap(), 114);
        assert_eq!(actor.call(sample, (false,)).unwrap(), 907);
        assert_eq!(actor.call(sample, (true,)).unwrap(), 1503);
        let (gate, done) = actor.pending::<i32>().unwrap();
        let task = actor.submit(waiting, (&gate,)).unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        reject_category_change(&program, artifact.program().program(), &cancel);
        assert_eq!(actor.call(read, (5,)).unwrap(), 115);
        standard_editor(&original, &cancel)(&program, &changed);

        // Replace (15, 3) in the old Vec and query the original (10, 2) key.
        assert_eq!(actor.call(advance, (6,)).unwrap(), 273);
        let garbage = "x".repeat(1024);
        for _ in 0..16 {
            drop(actor.root_string_with_cancel(&garbage, &cancel).unwrap());
        }

        // The old closure and parked frame retain different snapshots and
        // constants (100 and 200). Both call the current doubling method.
        actor.start_backend_observation();
        assert_eq!(actor.call(read, (4,)).unwrap(), 118);
        // One call site sees an old closure with a current inner call and
        // a named value whose new body is no longer taken by address.
        assert_eq!(actor.call(sample, (false,)).unwrap(), 1907);
        assert_eq!(actor.call(sample, (true,)).unwrap(), 2509);
        let calls = actor.take_backend_observation().unwrap();
        assert_eq!(calls.jit > 0, jit);
        assert_eq!(calls.interpreted > 0, !jit);
        assert!(done.complete(7).unwrap());
        let before = actor.jit_entries();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        assert_eq!(task.outcome().unwrap().result().unwrap(), 493);
        assert_eq!(actor.jit_entries() > before, jit);

        // The same handles now create the new bodies, reading (27, 3) from
        // the updated Vec and a fresh snapshot of (20, 2) in the closure.
        actor.call(start, (20,)).unwrap();
        assert_eq!(actor.call(read, (4,)).unwrap(), 328);
        assert_eq!(actor.call(sample, (false,)).unwrap(), 1908);
        assert_eq!(actor.call(sample, (true,)).unwrap(), 2509);
        let (gate, done) = actor.pending::<i32>().unwrap();
        assert!(done.complete(7).unwrap());
        let fresh = actor.submit(waiting, (&gate,)).unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        assert_eq!(fresh.outcome().unwrap().result().unwrap(), 813);
    }
}
