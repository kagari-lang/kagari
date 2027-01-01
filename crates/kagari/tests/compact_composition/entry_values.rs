//! Exact entry results and actor state that a scalar main cannot describe.
use super::{build, covered, engines, input, load, standard, stripped_route};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::native::jit;
use kagari_exec::{
    ids::FunctionRef,
    jit::{InstalledOp, Intrinsic, JitInstruction},
    numeric_exec::method::NumericMethod,
};
use kagari_runtime::{
    compact::{CompactProviders, DriveStatus, RuntimeLimits},
    error::RuntimeErrorKind,
};
use rstest::rstest;

#[rstest]
#[case::bytes("bytes", "syntax/byte-literals.kgr")]
#[case::chars("chars", "syntax/char-literals.kgr")]
#[case::futures("async", "syntax/async.kgr")]
fn entry_types(#[case] contract: &str, #[case] path: &str) {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let image = build(&session, &format!("memory://{path}"), &input(path));
    let bytes = image.to_bytes(&cancel).unwrap();
    for product in [image.into_parts().0, load(&bytes, &cancel)] {
        let linked = standard(&cancel).link(product, &cancel).unwrap();
        let mut actor = linked.runtime(Default::default());
        match contract {
            "bytes" => assert_eq!(
                actor
                    .run_entry_with_cancel(&cancel)
                    .unwrap()
                    .scalar::<i32>(),
                Some(1)
            ),
            "chars" => assert_eq!(
                actor.run_entry_with_cancel(&cancel).unwrap().scalar::<()>(),
                Some(())
            ),
            "async" => {
                let blocks = linked.bind_async::<(), i32>("blocks").unwrap();
                let task = actor.submit(blocks, ()).unwrap();
                assert!(task.outcome().is_none());
                assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
                assert_eq!(task.outcome().unwrap().result().unwrap(), 12);
            }
            _ => unreachable!(),
        }
    }
    covered(contract, path);
}

#[test]
fn float_math_keeps_selected_leaf_widths_and_general_calls() {
    let path = "language/numeric_methods/float_math_visibility.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let image = build(&session, &format!("memory://{path}"), &input(path));
    let bytes = image.to_bytes(&cancel).unwrap();
    // The same Core installation can lower abs offline but must retain
    // the import for is_finite alongside the two optional Std imports.
    let product = image.program();
    let id = FunctionRef::new(
        product
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some("inverse"))
            .unwrap(),
    );
    let mut body = jit::project(product, id, &cancel).unwrap();
    let core = CompactProviders::core(&cancel).unwrap();
    assert!(
        core.specialize_core_body(product, id, &mut body, &cancel)
            .unwrap()
    );
    let mut calls = 0;
    let mut primitives = Vec::new();
    for op in body.blocks.iter().flat_map(|b| &b.instructions) {
        match op {
            JitInstruction::Primitive { kind, .. } => primitives.push(kind),
            JitInstruction::Call(_) => calls += 1,
            _ => {}
        }
    }
    assert_eq!(calls, 3);
    assert!(matches!(
        primitives.as_slice(),
        [InstalledOp::Intrinsic(Intrinsic::Numeric(
            NumericMethod::Abs(_)
        ))]
    ));
    let mut fresh = Some(image.into_parts().0);
    for (engine, jit) in engines(|| standard(&cancel)) {
        for (product, stripped) in fresh
            .take()
            .map(|product| (product, false))
            .into_iter()
            .chain([(load(&bytes, &cancel), true)])
        {
            let linked = engine.link(product, &cancel).unwrap();
            let mut actor = linked.runtime(Default::default());
            let main = linked.bind::<(), (f32, f64)>("main").unwrap();
            let (sine, power) = actor.call(main, ()).unwrap();
            assert!((sine - 1.0f32.sin()).abs() < 0.00001);
            assert_eq!(power, 0.25);
            let angles = linked
                .bind::<(f32, f64), (f32, f64, f64)>("angles")
                .unwrap();
            actor.start_backend_observation();
            let (sin, cos, tan) = actor.call(angles, (-0.0, 0.75)).unwrap();
            assert_eq!(sin.to_bits(), (-0.0f32).to_bits());
            assert!((cos - 0.75f64.cos()).abs() < 1e-14);
            assert!((tan - 0.75f64.tan()).abs() < 1e-14);
            let (sin, cos, tan) = actor.call(angles, (f32::INFINITY, f64::NAN)).unwrap();
            assert!(sin.is_nan() && cos.is_nan() && tan.is_nan());
            let inverse = linked
                .bind::<(f64, f64, f32), (f64, f32, bool)>("inverse")
                .unwrap();
            let (angle, arc, finite) = actor.call(inverse, (2.0, -1.0, -0.0)).unwrap();
            assert!((angle - 2.0f64.atan2(-1.0)).abs() < 1e-14);
            assert_eq!(arc.to_bits(), (-0.0f32).to_bits());
            assert!(finite);
            let (angle, arc, finite) = actor.call(inverse, (0.0, f64::NAN, 2.0)).unwrap();
            assert!(angle.is_nan() && arc.is_nan() && !finite);
            let seen = actor.take_backend_observation().unwrap();
            assert_eq!(seen.interpreted, if jit { 0 } else { 4 });
            assert_eq!(seen.jit, if jit { 4 } else { 0 });
            if stripped {
                stripped_route(path, jit, seen.jit > 0);
            }
        }
    }
    covered("math", path);
}

#[test]
fn live_numeric_results_survive_collection_and_trap_cleanup() {
    let path = "language/numeric_methods/allocating_result_carriers.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let image = build(&session, &format!("memory://{path}"), &input(path));
    let bytes = image.to_bytes(&cancel).unwrap();
    for (engine, jit) in engines(|| standard(&cancel)) {
        let linked = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let fail = linked.bind::<(), bool>("fail").unwrap();
        let select = linked.bind::<(i32, i32, bool), i32>("select").unwrap();
        let after = linked.bind::<(), bool>("after").unwrap();
        let mut actor = linked.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        for (x, y) in [(0i32, 0), (i32::MIN, 1), (i32::MAX, 1), (-11, -7)] {
            let sum = x.checked_add(y);
            for store in [true, false] {
                let joined = if store { sum } else { x.checked_sub(y) };
                let calls = 1 + i32::from(joined.is_none());
                assert_eq!(
                    actor.call(select, (x, y, store)).unwrap(),
                    sum.unwrap_or(17) ^ joined.unwrap_or(17) ^ calls
                );
            }
        }
        for _ in 0..64 {
            let error = actor.call(fail, ()).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some("fail")
            );
            assert!(actor.call(after, ()).unwrap());
        }
        stripped_route(path, jit, actor.jit_entries() > 0);
    }
    covered("carriers", path);
}

#[test]
fn formatter_fault_precedes_later_operands() {
    let path = "language/string_interpolation/traps/formatter_traps_keep_the_origin_and_release_execution_roots.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let image = build(&session, &format!("memory://{path}"), &input(path));
    let bytes = image.to_bytes(&cancel).unwrap();
    for (engine, _) in engines(|| standard(&cancel)) {
        let linked = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let healthy = linked.bind::<(), i32>("healthy").unwrap();
        let mut actor = linked.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        for _ in 0..64 {
            let Err(error) = actor.run_entry_with_cancel(&cancel) else {
                panic!("expected formatter fault")
            };
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some("display")
            );
            assert_eq!(actor.call(healthy, ()).unwrap(), 42);
        }
    }
    covered("trap", path);
}

#[test]
fn callbacks_preserve_effects_and_leave_the_actor_reusable() {
    let path = "language/collection_callbacks/content_callbacks.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(&session, &format!("memory://{path}"), &input(path))
        .to_bytes(&cancel)
        .unwrap();
    for (engine, jit) in engines(|| standard(&cancel)) {
        let linked = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let mut actor = linked.runtime(RuntimeLimits {
            max_stack_bytes: 32 * 1024,
            max_heap_bytes: 8192,
        });
        let make = linked.bind_interface_func::<()>("make").unwrap();
        for (helper, mode) in (0..=6)
            .map(|mode| (false, mode))
            .chain((0..=4).map(|mode| (true, mode)))
        {
            let receiver = actor.call_interface_func(&make, (), &cancel).unwrap();
            let set = linked
                .bind_interface_method::<(i32,), ()>(&receiver, "mode")
                .unwrap();
            actor
                .call_interface_method(&receiver, &set, (mode,), &cancel)
                .unwrap();
            let result = if mode >= 5 {
                let hash = linked
                    .bind_interface_method::<(), i64>(&receiver, "hash_items")
                    .unwrap();
                actor
                    .call_interface_method(&receiver, &hash, (), &cancel)
                    .map(|_| true)
            } else {
                let compare = linked
                    .bind_interface_method::<(bool,), bool>(&receiver, "compare")
                    .unwrap();
                actor.call_interface_method(&receiver, &compare, (helper,), &cancel)
            };
            match mode {
                0 | 2 => assert_eq!(result.unwrap(), mode == 0),
                1 | 5 => {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
                    assert_eq!(
                        error.to_string(),
                        "native call failed: collection changed during iteration"
                    );
                }
                3 => {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
                    assert_eq!(error.to_string(), "integer division by zero");
                }
                4 | 6 => assert_eq!(result.unwrap_err().kind(), RuntimeErrorKind::StackOverflow),
                _ => unreachable!(),
            }
            let calls = linked
                .bind_interface_method::<(), i32>(&receiver, "calls")
                .unwrap();
            let calls = actor
                .call_interface_method(&receiver, &calls, (), &cancel)
                .unwrap();
            if matches!(mode, 4 | 6) {
                assert!(calls > 1);
            } else {
                assert_eq!(calls, 1);
            }
            let size = linked
                .bind_interface_method::<(), u64>(&receiver, "size")
                .unwrap();
            assert_eq!(
                actor
                    .call_interface_method(&receiver, &size, (), &cancel)
                    .unwrap(),
                u64::from(!matches!(mode, 1 | 2 | 5))
            );
        }
        stripped_route(path, jit, actor.jit_entries() > 0);
    }
    covered("callback", path);
}
