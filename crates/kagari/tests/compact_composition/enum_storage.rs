//! Run the historical enum workload on Compact with an integrated heap quota.
use super::stripped::{build, change_instruction, engines, load, standard_editor};
use crate::edit::editor;
use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, SourceSession, export},
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::{JitMode, engine::with_jit};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    program::{DebugLocal, LocalKind},
    verify::VerifiedCompactProgram,
    word::{AggregateMember, Opcode, Operands},
};
use kagari_exec::{abi::representation::SlotBank, ids::FunctionRef};
use kagari_runtime::{
    compact::{DriveStatus, FutureRoot, Program, RuntimeLimits, ValueRoot},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

const SOURCE_NAME: &str = "memory://enum-layout-baseline.kgr";
const INPUT: u64 = 1_024;
const SUM: u64 = INPUT * (INPUT - 1) / 2;
const HEAP: usize = 256 * 1024;

fn struct_ty(module: ModuleIdentity, name: &str, arguments: Vec<Ty>) -> Ty {
    let root = DefinitionId::root(module).unwrap();
    Ty::structure(NominalTy {
        declaration: root.child(DefinitionKind::Struct, name, 0).unwrap(),
        arguments,
        associated_types: Default::default(),
    })
}

#[test]
fn historical_enum_workloads_execute_under_the_compact_heap_quota() {
    let cancel = CancellationToken::default();
    let bytes = {
        let session = SourceSession::standard(None, &cancel).unwrap();
        let source = include_str!("../fixtures/measurements/enum-layout-baseline.kgr");
        build(&session, SOURCE_NAME, source)
            .to_bytes(&cancel)
            .unwrap()
    };
    let product = load(&bytes, &cancel);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(product, &cancel).unwrap();
    let limits = RuntimeLimits {
        max_heap_bytes: HEAP,
        ..RuntimeLimits::default()
    };

    for name in [
        "scalar",
        "object_alias",
        "option_some",
        "option_none",
        "result_ok",
        "result_err_capture",
        "result_err_alias",
        "result_err_forward",
        "object_option",
        "user_enum",
        "nested_option",
    ] {
        let entry = program.bind::<(u64,), u64>(name).unwrap();
        let budget = match name {
            // Empty cases remain immediate. Live full-width payloads
            // occupy one canonical leaf, with a second for a nested case.
            "scalar" | "option_none" => 0,
            "option_some" | "result_ok" | "result_err_capture" | "result_err_alias"
            | "result_err_forward" | "user_enum" | "nested_option" => 64,
            _ => HEAP,
        };
        let mut runtime = program.runtime(RuntimeLimits {
            max_heap_bytes: budget,
            ..limits
        });
        for _ in 0..7 {
            assert_eq!(
                runtime.call_with_cancel(entry, (INPUT,), &cancel).unwrap(),
                SUM,
                "{name}"
            );
        }
    }

    let scalar = Ty::builtin(BuiltinType::U64);
    let player = struct_ty(ModuleIdentity::single_file(SOURCE_NAME), "Player", vec![]);
    let option = binding::option(scalar.clone());
    let result = binding::result(scalar.clone(), scalar.clone());
    for (name, element) in [
        ("scalar_storage", scalar),
        ("object_storage", player),
        ("option_storage", option),
        ("result_storage", result.clone()),
        ("error_storage", result),
    ] {
        assert_storage(&program, name, element, limits, &cancel);
    }
}

fn assert_storage(
    program: &Program,
    name: &str,
    element: Ty,
    limits: RuntimeLimits,
    cancel: &CancellationToken,
) {
    let module = ModuleIdentity::new("kagari-std", ["collections", "sequence", "vec"]).unwrap();
    let expected = struct_ty(module, "Vec", vec![element.clone()]);
    let args = [element];
    assert_eq!(program.public_type("Vec", &args).unwrap().ty, expected);
    let make = program
        .bind_struct_as::<(u64,)>(name, "Vec", &args)
        .unwrap();
    let check_probe = |probe: &str| {
        let signature = program.function_metadata(probe).unwrap().signature;
        assert_eq!(signature.params.len(), 1, "{probe}");
        assert_eq!(signature.params[0], expected, "{probe}");
        assert_eq!(signature.result, Ty::builtin(BuiltinType::U64), "{probe}");
    };
    check_probe(&format!("{name}_len"));

    let (make, len, sum) = if name == "option_storage" {
        check_probe("option_storage_sum");
        let receiver = "RetainedOptions";
        let make = program
            .bind_struct_as::<(u64,)>("retained_options", receiver, &[])
            .unwrap();
        let len = program
            .bind_method::<(), u64>(receiver, &[], "len", &[])
            .unwrap();
        let sum = program
            .bind_method::<(), u64>(receiver, &[], "sum", &[])
            .unwrap();
        (make, len, Some(sum))
    } else {
        let len = program
            .bind_method::<(), u64>("Vec", &args, "len", &[])
            .unwrap();
        (make, len, None)
    };
    let mut runtime = program.runtime(limits);
    let ballast = "b".repeat(192 * 1024);
    let pressure = "p".repeat(128 * 1024);
    for _ in 0..3 {
        let values = runtime
            .call_struct_with_cancel(&make, (INPUT,), cancel)
            .unwrap();
        let ballast = runtime.root_string_with_cancel(&ballast, cancel).unwrap();
        let Err(error) = runtime.root_string_with_cancel(&pressure, cancel) else {
            panic!("both Strings fit while ballast is still rooted: {name}");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        drop(ballast);
        // This allocation needs the retired ballast to be swept while the Vec is rooted.
        drop(runtime.root_string_with_cancel(&pressure, cancel).unwrap());
        assert_eq!(
            runtime
                .call_method_with_cancel(&values, &len, (), cancel)
                .unwrap(),
            INPUT,
            "{name}"
        );
        if let Some(sum) = &sum {
            assert_eq!(
                runtime
                    .call_method_with_cancel(&values, sum, (), cancel)
                    .unwrap(),
                SUM,
                "{name}"
            );
        }
    }
}

#[test]
fn retained_map_cursors_cross_current_direct_and_erased_pulls_with_live_pairs() {
    const SOURCE: &str = include_str!("../fixtures/embedding/map-cursor-handoff.kgr");
    type Read = (i32, i32, i32, i32);

    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let uri = "memory:///map-cursor-handoff.kgr";
    let original = session
        .compile_source(SourceFile::new(uri, SOURCE))
        .unwrap();
    let direct = export(&original, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    // Both versions index the generic result so the array provider
    // dependency is present before the first patch.
    let changed = SOURCE
        .replace("val origin = 1;", "val origin = 2;")
        .replace(
            "TRACE += 1;",
            "TRACE += 10; val view: Iterator<Item = I::Item> = cursor;",
        )
        .replace("[cursor.next()]", "[view.next()]");

    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let program = engine
            .link(load(&direct, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let start = program.bind::<(), ()>("start").unwrap();
        let finish = program.bind::<(), ValueRoot<Read>>("finish").unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        // The closure owns both cursors. Each current pull returns Some and then
        // None. After clear, only the saved pair holds its key and value across
        // scratch allocations that exceed the heap several times over.
        let mut publish = standard_editor(&original, &cancel);
        for (erasing, expected) in [(true, (1, 37, 57, 40)), (false, (2, 37, 57, 4))] {
            actor.call(start, ()).unwrap();
            publish(&program, if erasing { &changed } else { SOURCE });
            let before = actor.jit_entries();
            let result = actor.call(finish, ()).unwrap();
            assert_eq!(actor.jit_entries() > before, jit);
            assert_eq!(
                actor
                    .decode_value(&result, Default::default(), &cancel)
                    .unwrap(),
                expected
            );
        }
    }
}

#[test]
fn retained_calls_adapt_the_current_group_transport_in_both_directions() {
    const SOURCE: &str = include_str!("../fixtures/embedding/wide-transport.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    // An old closure can resume in a current body that calls a new slot
    // with a managed argument. No such slot exists on the original lease.
    let split_source = SOURCE.split_once("\nfn index(").unwrap().0;
    let original = session
        .compile_source(SourceFile::new(
            "memory:///wide-transport.kgr",
            split_source,
        ))
        .unwrap();
    let options = ArtifactOptions::default();
    let split = export(&original, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let product = load(&split, &cancel);
    let (invalid, pc) = mismatch(&product, "direct", Opcode::GetEnumPayloadScalar, 0, &cancel);
    let (vacant, vacant_pc) = mismatch(
        &product,
        "read_report",
        Opcode::GetEnumPayloadRef,
        1,
        &cancel,
    );
    // Supply entry watches independently on the optimized transport.
    // Both functions receive their first parameter in reference slot zero.
    let mut draft = product.program().clone();
    for (function, name) in [("read_report", "result"), ("select", "a")] {
        let index = draft
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(function))
            .unwrap();
        let entry = product.instructions(FunctionRef::new(index)).unwrap()[0];
        let locals = &mut draft.functions[index].debug.locals;
        assert!(locals.is_empty());
        locals.push(DebugLocal {
            name: name.to_owned(),
            kind: LocalKind::Local,
            mutable: false,
            depth: 0,
            bank: SlotBank::Ref,
            slot: 0,
            pcs: 0..u32::try_from(entry.next_pc).unwrap(),
        });
    }
    let split = CompactArtifact::from_verified(
        VerifiedCompactProgram::new(draft, &cancel).unwrap(),
        &cancel,
    )
    .unwrap()
    .to_bytes(&cancel)
    .unwrap();
    // The last generation drops the managed-to-managed caller of select.
    // Older closures still name the same slot with a managed window.
    let single = SOURCE.replace(
        "select(saved[0u64], first, saved[1u64])",
        "if first { saved[1u64] } else { saved[0u64] }",
    );
    // The patch calls the installed hold through the declared ABI. Arrays
    // and Tracker store both words directly. Force both select ports and
    // the method input through it. Reverse the choice to observe publication.
    let boxed = SOURCE
            .replace("val entry = pair;", "val data = [pair]; val entry = data[0];")
            .replace("    answer\n", "    val results = [answer]; results[0]\n")
            .replace("Ok(entry[0])", "Ok(entry[0] + 5i64)")
            .replace("val snapshot = point;", "val history = [point, point]; val snapshot = history[index];")
            .replace("self.total += delta;", "self.saved = hold(reading); self.total += delta + 100i64;")
            .replace("match reading {", "match self.saved {")
            .replace("tracker(10i64)", "tracker(20i64)")
            .replace("read_report(saved, delta)", "val values = [saved]; read_report(values[0], delta + 5i64)")
            .replace("resume_report(saved, delta) + 100i64", "resume_report(saved, delta) + 200i64")
            .replace("identity(packet)", "val held = [packet]; val copy = [identity(held[0])]; copy[0]")
            .replace("(a[0], b[0])", "val inputs = [a]; val other = [b]; val pairs = [(other[0][0], inputs[0][0])]; pairs[0]")
            .replace(
                "if first {\n        a\n    } else {\n        b\n    }",
                "val values = [hold(b), hold(a)]; hold(values[index(hold(values[0u64]), first)])",
            )
            .replace(
                "val original = Some(n);",
                "val original = Some(n - 9223372036854775770i64);",
            );
    for (engine, jit) in [
        (core_engine(&cancel).unwrap(), false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (
            with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
                .unwrap()
                .require_jit_entry(),
            true,
        ),
    ] {
        let other = engine.link(load(&invalid, &cancel), &cancel).unwrap();
        let direct = other.bind::<(i64, bool), i64>("direct").unwrap();
        let mut actor = other.runtime(RuntimeLimits {
            // Both execution engines can carry the whole value without a wrapper.
            max_heap_bytes: 0,
            ..Default::default()
        });
        let error = actor.call(direct, (-1, true)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(
            error.to_string(),
            "enum payload expected variant 0, found 1"
        );
        assert_eq!(error.location().unwrap().word_pc(), pc);
        assert_eq!(actor.jit_entries() > 0, jit);
        assert_eq!(actor.call(direct, (17, true)).unwrap(), -1);
        // An Ok leaves the physical root vacant. The changed branch must
        // report the tag fault before projecting that slot into Owner.
        let broken = engine.link(load(&vacant, &cancel), &cancel).unwrap();
        let report = broken.bind::<(i64,), i64>("retained_report").unwrap();
        let mut actor = broken.runtime(Default::default());
        let error = actor.call(report, (8,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(
            error.to_string(),
            "enum payload expected variant 1, found 0"
        );
        assert_eq!(error.location().unwrap().word_pc(), vacant_pc);
        assert_eq!(actor.jit_entries() > 0, jit);
        let program = engine
            .link(load(&split, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let direct = program.bind::<(i64, bool), i64>("direct").unwrap();
        let retained = program.bind::<(bool,), i64>("retained").unwrap();
        let prior = program.bind::<(bool,), i64>("prior").unwrap();
        let mut probe = program.runtime(RuntimeLimits {
            // Both execution engines can carry the whole value without a wrapper.
            max_heap_bytes: 0,
            ..Default::default()
        });
        for (args, expected) in [
            ((-7, true), -1),
            ((0, true), 0),
            ((i64::MAX, true), i64::MAX),
            ((42, false), i64::MIN),
        ] {
            assert_eq!(probe.call(direct, args).unwrap(), expected);
        }
        let nested = program.bind::<(i64,), i64>("nested").unwrap();
        for (input, expected) in [
            (i64::MIN, i64::MIN),
            (-1, -11),
            (-2, -7),
            (0, 0),
            (i64::MAX, i64::MAX),
        ] {
            assert_eq!(probe.call(nested, (input,)).unwrap(), expected);
        }
        // An early exit skips both increments. A normal result reaches
        // both of them, using the scalar sibling of the nested residual.
        let propagate = program.bind::<(i64, bool), i64>("propagate").unwrap();
        assert_eq!(probe.call(propagate, (i64::MAX, true)).unwrap(), i64::MAX);
        assert_eq!(
            probe.call(propagate, (i64::MIN, false)).unwrap(),
            i64::MIN + 2
        );
        // Reuse the same private result area for a triple and two pairs.
        // Float payloads may coincide with any proposed sentinel.
        let coord = program.bind::<(f64, f64, bool), f64>("coord").unwrap();
        for (x, y) in [(u64::MAX, 1 << 63), (0, 0x7ff8_0000_0000_0005)] {
            for choose in [true, false] {
                let args = (f64::from_bits(x), f64::from_bits(y), choose);
                let value = probe.call(coord, args).unwrap();
                assert_eq!(value.to_bits(), if choose { x } else { y });
            }
        }
        assert_eq!(probe.jit_entries() > 0, jit);
        // The same generic application both consumes and produces managed
        // storage here. Force reclamation while alternating the active tag.
        let stored = program.bind::<(i64, bool), i64>("stored").unwrap();
        let mut small = program.runtime(RuntimeLimits {
            max_heap_bytes: 128,
            ..Default::default()
        });
        for n in 0..12 {
            assert_eq!(small.call(stored, (n, true)).unwrap(), n);
            assert_eq!(small.call(stored, (n, false)).unwrap(), -1);
        }
        assert_eq!(small.jit_entries() > 0, jit);
        let observed = program.bind_async::<(), i64>("observed").unwrap();
        let mut debug = program.runtime(Default::default());
        let task = debug.submit(observed, ()).unwrap();
        let mut snapshot = None;
        let mut owner_snapshot = None;
        let mut tuple_ops = Vec::new();
        assert_eq!(
            debug
                .drive_observed(&mut |point| {
                    let site = point.site(0).unwrap();
                    if site.function.declaration.name() == Some("combine") {
                        tuple_ops.push(point.opcode());
                    }
                    if site.function.declaration.name() == Some("read_report") && site.pc == 0 {
                        owner_snapshot = Some(point.watch(0, "result").unwrap());
                    } else if site.function.declaration.name() == Some("select") && site.pc == 0 {
                        snapshot = Some(point.watch(0, "a").unwrap());
                    }
                })
                .unwrap(),
            DriveStatus::Idle
        );
        assert_eq!(task.outcome().unwrap().result().unwrap(), 11);
        for op in [
            Opcode::MakeTuple,
            Opcode::GetTupleFieldScalar,
            Opcode::ReturnRef,
        ] {
            assert!(tuple_ops.contains(&op), "{tuple_ops:?}");
        }
        let player = struct_ty(
            ModuleIdentity::single_file("memory:///wide-transport.kgr"),
            "Owner",
            vec![],
        );
        assert_eq!(
            owner_snapshot.unwrap().ty(),
            Some(&binding::result(Ty::builtin(BuiltinType::I64), player))
        );
        let watched = snapshot.expect("observed the grouped parameter at entry");
        assert_eq!(
            watched.ty(),
            Some(&binding::option(Ty::builtin(BuiltinType::I64)))
        );
        assert_eq!(watched.scalar::<i64>(), None);
        // Only the parked Future owns the Err and its Owner. Restore the
        // managed value into the original frame, then call the currently
        // selected synchronous helper with its own physical signature.
        let waiting = program
            .bind_async::<(FutureRoot<i64>, i64), i64>("waiting")
            .unwrap();
        let mut paused = program.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        let mut edit = editor(&original, &options.lowering);
        let mut publish = |text: &str, expected: i64| {
            let (gate, done) = paused.pending::<i64>().unwrap();
            let task = paused.submit(waiting, (&gate, 17)).unwrap();
            assert_eq!(paused.drive_ready().unwrap(), DriveStatus::Waiting);
            assert!(task.outcome().is_none());
            let garbage = "parked-result".repeat(32);
            for _ in 0..24 {
                drop(paused.root_string_with_cancel(&garbage, &cancel).unwrap());
            }
            edit(&program, text);
            assert!(done.complete(7).unwrap());
            assert!(task.outcome().is_none());
            let before = paused.jit_entries();
            assert_eq!(paused.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(task.outcome().unwrap().result().unwrap(), expected);
            assert_eq!(paused.jit_entries() > before, jit);
        };
        let mut old = program.runtime(Default::default());
        assert_eq!(old.call(retained, (true,)).unwrap(), i64::MAX);
        assert_eq!(old.call(prior, (true,)).unwrap(), 19);
        // These distinct closures share one mutable triple after the
        // factory exits. The successor forces a managed read in just
        // one sibling, so both new closures must agree on that layout.
        let write_point = program.bind::<(i64,), i64>("record_point").unwrap();
        let last_point = program.bind::<(u64,), i64>("last_point").unwrap();
        let mut captured = program.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        assert_eq!(captured.call(last_point, (0,)).unwrap(), -1);
        assert_eq!(captured.call(write_point, (i64::MIN,)).unwrap(), 0);
        let sample = program.bind::<(f64,), f64>("sample").unwrap();
        assert_eq!(old.call(sample, (8.0,)).unwrap(), -9.0);
        let receive = program.bind::<(i64,), i64>("retained_packet").unwrap();
        assert_eq!(small.call(receive, (101,)).unwrap(), 101);
        // A mixed result must preserve identity across an intervening
        // write, including when the retained frame crosses both adapters.
        let report = program.bind::<(i64,), i64>("retained_report").unwrap();
        let mut events = program.runtime(RuntimeLimits {
            max_heap_bytes: 192,
            ..Default::default()
        });
        assert_eq!(events.call(report, (-3,)).unwrap(), -2);
        assert_eq!(events.call(report, (3,)).unwrap(), 3);
        let branch = program.bind::<(i64,), i64>("retained_branch").unwrap();
        assert_eq!(events.call(branch, (-7,)).unwrap(), -6);
        // The host always supplies a managed Option. Bind once, then keep
        // the same mutable receiver and record across both publications.
        let make = program
            .bind_struct_as::<(i64,)>("tracker", "Tracker", &[])
            .unwrap();
        let method = program
            .bind_method::<(i64, ValueRoot<Option<i64>>), i64>("Tracker", &[], "record", &[])
            .unwrap();
        let mut host = program.runtime(Default::default());
        let tracker = host.call_struct_with_cancel(&make, (40,), &cancel).unwrap();
        let reading = host
            .encode_value(Some(-9i64), Default::default(), &cancel)
            .unwrap();
        let mut record = || {
            host.call_method_with_cancel(&tracker, &method, (4, &reading), &cancel)
                .unwrap()
        };
        assert_eq!(record(), 35);

        // The closure retains its own starting amount. Its inner call
        // selects the new method with a fresh, otherwise unrooted receiver.
        let tracked = program.bind::<(i64,), i64>("retained_record").unwrap();
        let run = |bytes| {
            program.runtime(RuntimeLimits {
                max_heap_bytes: bytes,
                ..Default::default()
            })
        };
        let mut original = run(80);
        assert_eq!(original.call(tracked, (i64::MIN,)).unwrap(), i64::MIN + 13);
        assert_eq!(original.jit_entries() > 0, jit);
        // The stored closure always escapes. Before replacement the JIT can
        // scalarize its fresh Tracker across the factory and method. The VM
        // must also fit the 32-byte receiver, without an Option wrapper.
        let required = if jit { 16 } else { 48 };
        let short = run(required - 1).call(tracked, (7,)).unwrap_err();
        assert_eq!(short.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        if jit {
            assert_eq!(run(required).call(tracked, (7,)).unwrap(), 20);
        }
        // Keep a 48-byte actor through both updates. Its old closure
        // must now pass a real receiver to the current implementation.
        let mut exact = run(48);
        assert_eq!(exact.call(tracked, (7,)).unwrap(), 20);
        // The first resume keeps +100, but the new managed helper adds 5.
        publish(&boxed, 100 + 17 + 7 + 5 + 1);
        assert_eq!(record(), 130);
        let pressure = "history".repeat(128);
        for _ in 0..8 {
            drop(
                captured
                    .root_string_with_cancel(&pressure, &cancel)
                    .unwrap(),
            );
        }
        assert_eq!(captured.call(write_point, (i64::MAX,)).unwrap(), i64::MIN);
        assert_eq!(captured.call(last_point, (0,)).unwrap(), i64::MAX);
        assert_eq!(captured.call(last_point, (1,)).unwrap(), i64::MIN);
        // The patch imports hold with a managed native boundary. The VM
        // keeps the same component layout through the new method and
        // transfers the complete value to the field's physical storage.
        let changed = exact.call(tracked, (7,));
        if jit {
            assert_eq!(
                changed.unwrap_err().kind(),
                RuntimeErrorKind::ResourceLimitExceeded
            );
        } else {
            assert_eq!(changed.unwrap(), 120);
        }
        let mut replacement = run(80);
        // Reclaim the previous receiver while preserving the root prefix,
        // including the native adapter's materialized argument.
        for n in 1..6 {
            assert_eq!(original.call(tracked, (n,)).unwrap(), 113 + n);
            assert_eq!(replacement.call(tracked, (n,)).unwrap(), 123 + n);
        }
        for i in 1..20 {
            assert_eq!(events.call(report, (-i,)).unwrap(), 1 - i);
            assert_eq!(events.call(report, (i,)).unwrap(), i + 5);
            assert_eq!(events.call(branch, (-i,)).unwrap(), 1 - i);
            assert_eq!(events.call(branch, (i,)).unwrap(), i);
        }
        // A retained caller splits both sides of the transfer. Current
        // storage now needs an edge to the inner leaf across a heap poll.
        for n in 0..16 {
            assert_eq!(small.call(receive, (n,)).unwrap(), n);
        }
        assert_eq!(old.call(sample, (8.0,)).unwrap(), 8.0);
        assert_eq!(old.call(prior, (true,)).unwrap(), 23);
        assert_eq!(small.call(stored, (42, false)).unwrap(), 42);
        // The replacement allocates a real array. Keep the zero-byte
        // limit and verify the changed branch separately with headroom.
        let changed = probe.call(direct, (123, true));
        assert_eq!(
            changed.unwrap_err().kind(),
            RuntimeErrorKind::ResourceLimitExceeded
        );
        assert_eq!(old.call(direct, (123, true)).unwrap(), i64::MIN);
        assert_eq!(old.call(retained, (true,)).unwrap(), -11);
        assert_eq!(old.call(retained, (false,)).unwrap(), i64::MAX);
        let mut middle = program.runtime(Default::default());
        assert_eq!(middle.call(retained, (false,)).unwrap(), 37);
        assert_eq!(middle.call(sample, (7.0,)).unwrap(), 7.0);
        assert_eq!(middle.call(receive, (103,)).unwrap(), 103);
        assert_eq!(middle.call(report, (2,)).unwrap(), 7);
        assert_eq!(middle.call(write_point, (17,)).unwrap(), 0);
        assert_eq!(middle.call(write_point, (-8,)).unwrap(), 17);
        assert_eq!(middle.call(last_point, (1,)).unwrap(), 17);
        assert_eq!(middle.call(branch, (i64::MAX,)).unwrap(), i64::MAX);
        // The second keeps +200 and now enters the grouped helper.
        publish(&single, 200 + 17 + 7 + 1);
        assert_eq!(record(), 125);
        assert_eq!(middle.call(last_point, (0,)).unwrap(), -8);
        assert_eq!(captured.call(last_point, (1,)).unwrap(), i64::MIN);
        assert_eq!(exact.call(tracked, (7,)).unwrap(), 20);
        for n in 1..6 {
            assert_eq!(replacement.call(tracked, (-n,)).unwrap(), 23 - n);
        }
        assert_eq!(middle.call(branch, (i64::MIN,)).unwrap(), i64::MIN + 1);
        assert_eq!(middle.call(branch, (0,)).unwrap(), 0);
        for i in 1..5 {
            assert_eq!(middle.call(report, (-i,)).unwrap(), 1 - i);
            assert_eq!(middle.call(report, (i,)).unwrap(), i);
            assert_eq!(events.call(report, (-i,)).unwrap(), 1 - i);
        }
        assert_eq!(middle.call(receive, (104,)).unwrap(), 104);
        assert_eq!(small.call(receive, (105,)).unwrap(), 105);
        assert_eq!(middle.call(sample, (7.0,)).unwrap(), -9.0);
        assert_eq!(old.call(sample, (8.0,)).unwrap(), -9.0);
        assert_eq!(old.call(prior, (true,)).unwrap(), 19);
        assert_eq!(middle.call(prior, (true,)).unwrap(), 23);
        assert_eq!(middle.call(retained, (true,)).unwrap(), 37);
        assert_eq!(middle.call(retained, (false,)).unwrap(), -11);
        assert_eq!(old.call(retained, (true,)).unwrap(), i64::MAX);
        assert_eq!(probe.call(direct, (123, true)).unwrap(), 123);
    }
}

// Make the other tag reach the selected projection. The payload type is valid and the
// program passes verification, but the branch proves a different ordinal.
pub(super) fn mismatch(
    product: &VerifiedCompactProgram,
    name: &str,
    opcode: Opcode,
    expected: u32,
    cancel: &CancellationToken,
) -> (Vec<u8>, usize) {
    let index = product
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some(name))
        .unwrap();
    let code = product.instructions(FunctionRef::new(index)).unwrap();
    let test = code
        .iter()
        .find(|op| op.opcode == Opcode::TestEnumVariant)
        .unwrap();
    let payload = code.iter().find(|op| op.opcode == opcode).unwrap();
    let mut operands = test.operands;
    let Operands::AggregateRead { ref mut member, .. } = operands else {
        unreachable!()
    };
    assert_eq!(*member, AggregateMember::Variant(expected));
    *member = AggregateMember::Variant(expected ^ 1);
    (
        change_instruction(product, index, test, operands, cancel),
        payload.start_pc,
    )
}

#[test]
fn retained_tuple_moves_after_a_newly_visible_enum_argument() {
    const SOURCE: &str = include_str!("../fixtures/embedding/growing-suffix.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    // The old image just forwards Reading. External KBC may omit the
    // unused operand even when the source producer includes it.
    let before = SOURCE
        .replace(
            "match input {\n        Reading::Value(value) => value,\n    }",
            "0i64",
        )
        .replace("f(Reading::Value(n), n)", "-2i64")
        .replace(
            "weight(input, (n, 3i64, 4i64))",
            "weight(input, (n, 5i64, 4i64))",
        );
    let original = session
        .compile_source(SourceFile::new("memory:///weight.kgr", &before))
        .unwrap();
    let options = ArtifactOptions::default();
    let old = export(&original, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let mut draft = load(&old, &cancel).program().clone();
    for module in &mut draft.modules {
        module
            .enumerations
            .retain(|ty| !matches!(ty.kind(), TyKind::Enum(layout) if layout.declaration.name() == Some("Reading")));
    }
    let old = CompactArtifact::from_verified(
        VerifiedCompactProgram::new(draft, &cancel).unwrap(),
        &cancel,
    )
    .unwrap()
    .to_bytes(&cancel)
    .unwrap();
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        let program = engine
            .link(load(&old, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let weight = program.bind::<(i64,), i64>("retained_weight").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(weight, (7,)).unwrap(), -2);
        editor(&original, &options.lowering)(&program, SOURCE);
        let before = actor.jit_entries();
        assert_eq!(actor.call(weight, (7,)).unwrap(), 46);
        assert_eq!(actor.jit_entries() > before, jit);
    }
}
