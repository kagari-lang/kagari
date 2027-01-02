//! Execute authored language witnesses through a stripped, independently linked image.
use super::stripped::{build, engines, load};
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::Origin,
    word::{Opcode, Operands},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::{
    compact::{Engine, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{language::Protocol, ty::TyKind};
use rstest::rstest;
use std::{fs, path::Path, slice};

mod derive;
mod entry_values;
mod evaluation;
mod packages;

const CONTRACTS: &str = include_str!("../fixtures/language/contracts.txt");

fn input(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = if path.starts_with("syntax/") {
        root.join("../../examples")
    } else {
        root.join("tests/fixtures")
    };
    fs::read_to_string(dir.join(path)).unwrap_or_else(|err| panic!("{path} {err}"))
}

fn covered(contract: &str, path: &str) {
    println!("KAGARI-COVERED {contract} {path}");
}

fn stripped_route(path: &str, jit: bool, native: bool) {
    let route = match (jit, native) {
        (false, false) => "vm",
        (true, true) => "native",
        _ => panic!("unexpected execution route for {path} (JIT {jit}, native {native})"),
    };
    println!("KAGARI-ROUTE {route} {path}");
}

fn standard(cancel: &CancellationToken) -> Engine {
    portable::installation(Default::default(), cancel)
        .unwrap()
        .into_engine()
}

fn scalar(
    session: &SourceSession,
    routes: &[(Engine, bool)],
    contract: &str,
    path: &str,
    text: &str,
) {
    let cancel = CancellationToken::default();
    let checked = session
        .compile_source(SourceFile::new(format!("memory://{path}"), text))
        .unwrap_or_else(|error| panic!("{path} source checking failed {error:?}"));
    let artifact = export(&checked, Default::default())
        .unwrap_or_else(|error| panic!("{path} artifact export failed {error:?}"));
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let run = |engine: &Engine, program| {
        let linked = engine
            .link(program, &cancel)
            .unwrap_or_else(|error| panic!("{path} link failed {error:?}"));
        let mut actor = linked.runtime(Default::default());
        actor.start_backend_observation();
        let result = actor
            .run_entry_with_cancel(&cancel)
            .unwrap_or_else(|error| panic!("{path} execution failed {error:?}"));
        match contract {
            "i32" | "lines" => assert_eq!(result.scalar::<i32>(), Some(42), "{path}"),
            "bool" => assert_eq!(result.scalar::<bool>(), Some(true), "{path}"),
            "i64" => assert_eq!(result.scalar::<i64>(), Some(42), "{path}"),
            _ => unreachable!(),
        }
        let counts = actor.take_backend_observation().unwrap();
        assert!(
            counts.jit == 0 || counts.interpreted == 0,
            "mixed scalar route {path} {counts:?}"
        );
        counts.jit > 0
    };
    assert!(!run(&routes[0].0, artifact.into_parts().0), "{path}");
    // Derive the variant from the input actually compiled, so repeating
    // the LF input cannot count as the CRLF check.
    let variant;
    let path = if contract == "lines" {
        assert!(text.contains('\n'));
        let ending = if text.contains('\r') {
            assert!(!text.replace("\r\n", "").contains(['\r', '\n']));
            "crlf"
        } else {
            "lf"
        };
        variant = format!("{path}#{ending}");
        &variant
    } else {
        path
    };
    for (engine, jit) in routes {
        stripped_route(path, *jit, run(engine, load(&bytes, &cancel)));
    }
}

// Share the source database and provider installation within a family.
// The actor and independently checked product belong to one execution.
#[rstest]
#[case::array_operations("language/array_operations/")]
#[case::associated_constants("language/associated_constants/")]
#[case::associated_types("language/associated_types/")]
#[case::callable_traits("language/callable_traits/")]
#[case::collection_access("language/collection_access/")]
#[case::collection_interfaces("language/collection_interfaces/")]
#[case::conversion_traits("language/conversion_traits/")]
#[case::default_methods("language/default_methods/")]
#[case::derive("language/derive/")]
#[case::generic_associated_types("language/generic_associated_types/")]
#[case::instantiation("language/instantiation/")]
#[case::interface_identity("language/interface_identity/")]
#[case::iteration_traits("language/iteration_traits/")]
#[case::library_namespaces("language/library_namespaces/")]
#[case::list_algorithms("language/list_algorithms/")]
#[case::never("language/never/")]
#[case::numeric_methods("language/numeric_methods/")]
#[case::numeric_operations("language/numeric_operations/")]
#[case::operator_traits("language/operator_traits/")]
#[case::result_option("language/result_option/")]
#[case::standard_traits("language/standard_traits/")]
#[case::string_interpolation("language/string_interpolation/")]
#[case::string_methods("language/string_methods/")]
#[case::syntax("syntax/")]
#[case::trait_inheritance("language/trait_inheritance/")]
#[case::try_protocols("language/try_protocols/")]
#[case::type_inference("language/type_inference/")]
fn scalar_contracts(#[case] family: &str) {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let routes: Vec<_> = engines(|| standard(&cancel)).into_iter().collect();
    let mut count = 0;
    for line in CONTRACTS.lines() {
        let (contract, path) = line.split_once(' ').unwrap();
        if path.starts_with(family) && matches!(contract, "i32" | "bool" | "i64") {
            scalar(&session, &routes, contract, path, &input(path));
            covered(contract, path);
            count += 1;
        }
    }
    assert_ne!(count, 0, "empty family {family}");
}

#[test]
fn interrupted_traversal_does_not_fuse_the_source_cursor() {
    let path = concat!(
        "language/iteration_traits/ordinary/",
        "lazy_cursors_allow_edits_when_no_further_source_read_is_needed.kgr"
    );
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(&session, &format!("memory://{path}"), &input(path))
        .to_bytes(&cancel)
        .unwrap();
    for (engine, _) in engines(|| standard(&cancel)) {
        let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let interrupted = program.bind::<(i32,), ()>("interrupted").unwrap();
        let mut actor = program.runtime(Default::default());
        for mode in [0, 1] {
            let error = actor.call(interrupted, (mode,)).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            assert_eq!(
                error.to_string(),
                "native call failed: collection changed during iteration"
            );
        }
    }
}

#[test]
fn sequence_reserve_bounds_copy_cost_and_preserves_wrapped_storage_on_failure() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///sequence-reserve.kgr",
            include_str!("../fixtures/measurements/sequence-reserve.kgr"),
        ))
        .unwrap();
    for (engine, jit) in engines(|| standard(&cancel)) {
        let artifact = export(&checked, Default::default()).unwrap();
        let bytes = artifact.to_bytes(&cancel).unwrap();
        for input in [artifact.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            let clamped = program.bind::<(), bool>("clamped").unwrap();
            let copied = program.bind::<(u64,), u64>("copied").unwrap();
            let mut actor = program.runtime(Default::default());
            actor.start_backend_observation();
            assert!(actor.call(clamped, ()).unwrap());
            for n in [1024, 4096] {
                assert_eq!(actor.call(copied, (n,)).unwrap(), n - 1);
            }
            assert_eq!(actor.take_backend_observation().unwrap().jit > 0, jit);

            let intact = program.bind::<(bool, u64, u64), bool>("intact").unwrap();
            let reserve = program.bind::<(bool, bool, u64), ()>("reserve").unwrap();
            for deque in [false, true] {
                // Two 512-word payloads plus headers fit; 512 + 1024 do not.
                let mut tight = program.runtime(RuntimeLimits {
                    max_heap_bytes: 10 * 1024,
                    ..Default::default()
                });
                assert!(tight.call(intact, (deque, 512, 0)).unwrap());
                for (i, (exact, extra, fault)) in [
                    (false, 1, RuntimeErrorKind::ResourceLimitExceeded),
                    (true, 512, RuntimeErrorKind::ResourceLimitExceeded),
                    (false, u64::MAX, RuntimeErrorKind::HostCallFailure),
                    (true, u64::MAX, RuntimeErrorKind::HostCallFailure),
                    (
                        false,
                        u64::from(u32::MAX),
                        RuntimeErrorKind::ResourceLimitExceeded,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    assert_eq!(
                        tight
                            .call(reserve, (deque, exact, extra))
                            .unwrap_err()
                            .kind(),
                        fault
                    );
                    assert!(tight.call(intact, (deque, 512, i as u64 + 1)).unwrap());
                }
                tight.call(reserve, (deque, true, 1)).unwrap();
                tight.call(reserve, (deque, true, 0)).unwrap();
                tight.call(reserve, (deque, false, 1)).unwrap();
                assert!(tight.call(intact, (deque, 513, 6)).unwrap());
            }
        }
    }
}

#[test]
fn range_faults_keep_the_first_failing_expression_and_completed_effects() {
    let path = concat!(
        "language/array_operations/ordinary/",
        "range_values_iterate_lazily_and_preserve_integer_width.kgr"
    );
    let text = input(path);
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(&session, &format!("memory://{path}"), &text)
        .to_bytes(&cancel)
        .unwrap();
    let artifact = load(&bytes, &cancel);
    let body = artifact
        .program()
        .functions
        .iter()
        .find(|f| f.identity.declaration.name() == Some("fail_range"))
        .unwrap();
    for (engine, jit) in engines(|| standard(&cancel)) {
        let linked = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let fail = linked.bind::<(i32, i32, i32), ()>("fail_range").unwrap();
        let reached = linked.bind::<(), i32>("reached").unwrap();
        let mut actor = linked.runtime(Default::default());
        for (args, message, expression, trace) in [
            ((0, 0, 0), "integer division by zero", "mark(1) / left", 1),
            ((1, 0, 0), "integer division by zero", "mark(2) / right", 12),
            ((1, 1, i32::MAX - 1), "integer overflow", "n + addend", 1233),
        ] {
            actor.start_backend_observation();
            let error = actor.call(fail, args).unwrap_err();
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit);
            assert_eq!(counts.interpreted > 0, !jit);
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(error.to_string(), message);
            let site = error.location().unwrap();
            assert_eq!(site.function().declaration.name(), Some("fail_range"));
            let origin = body
                .debug
                .origins
                .iter()
                .find(|o| o.pc as usize == site.word_pc())
                .unwrap();
            let Origin::Source { span, .. } = &origin.origin else {
                panic!("lost source of {expression}");
            };
            assert_eq!(&text[span.start as usize..span.end as usize], expression);
            assert_eq!(actor.call(reached, ()).unwrap(), trace);
        }
    }
}

#[test]
fn operator_traits_traps_skip_index_set_and_preserve_rhs_effects() {
    let path = concat!(
        "language/operator_traits/ordinary/",
        "operator_operands_and_index_getters_evaluate_once_in_order.kgr"
    );
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(&session, &format!("memory://{path}"), &input(path))
        .to_bytes(&cancel)
        .unwrap();
    for (engine, jit) in engines(|| standard(&cancel)) {
        let linked = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let divide = linked.bind::<(i32, i32, i32), ()>("divide").unwrap();
        let snapshot = linked.bind::<(), (i32, i32)>("snapshot").unwrap();
        // Trace digits: root 1, key 2, getter 3, RHS 4, setter 5.
        for (args, kind, trace) in [
            ((0, 1, 0), RuntimeErrorKind::ScriptTrap, 124),
            ((1, 1, 1), RuntimeErrorKind::IndexOutOfBounds, 1243),
            ((0, 0, 1), RuntimeErrorKind::ScriptTrap, 1243),
        ] {
            let mut actor = linked.runtime(Default::default());
            actor.start_backend_observation();
            let fault = actor.call(divide, args).unwrap_err();
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit, "{counts:?}");
            assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
            assert_eq!(fault.kind(), kind, "{args:?}");
            if kind == RuntimeErrorKind::ScriptTrap {
                assert_eq!(fault.to_string(), "integer division by zero");
            }
            assert_eq!(actor.call(snapshot, ()).unwrap(), (trace, 10), "{args:?}");
        }
    }
}

#[test]
fn byte_literals_and_multiline_strings_preserve_payload_across_line_endings() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let routes: Vec<_> = engines(|| standard(&cancel)).into_iter().collect();
    for path in [
        "language/array_operations/line_rules/byte_literals_preserve_payloads_fixed_types_and_line_rules.kgr",
        "language/string_interpolation/line_rules/raw_and_multiline_values_survive_source_artifacts_and_jit.kgr",
    ] {
        let lf = input(path).replace("\r\n", "\n");
        for text in [lf.clone(), lf.replace('\n', "\r\n")] {
            scalar(&session, &routes, "lines", path, &text);
        }
        covered("lines", path);
    }
}

#[test]
fn projection_and_erasure_select_each_call_independently() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let path = "language/collection_interfaces/closed_iterable_view.kgr";
    let image = build(&session, &format!("memory://{path}"), &input(path));
    let bytes = image.to_bytes(&cancel).unwrap();
    let verified = load(&bytes, &cancel);
    let program = verified.program();
    let calls = |name: &str| {
        let mut bodies = program.functions.iter().enumerate().filter(|(_, body)| {
            body.identity.module() == &program.modules[program.root.index()].identity
                && body.identity.declaration.name() == Some(name)
        });
        let caller = FunctionRef::new(bodies.next().unwrap().0);
        assert!(bodies.next().is_none(), "duplicate instance of {name}");
        let mut direct = Vec::new();
        let mut dynamic = Vec::new();
        for op in verified.instructions(caller).unwrap() {
            match (op.opcode, op.operands) {
                (Opcode::CallDirect, Operands::CallDirect { target, .. }) => {
                    direct.push(FunctionRef::new(target as usize))
                }
                (Opcode::CallInterface, Operands::CallInterface { contract, .. }) => {
                    let call = verified.interface_call(caller, contract).unwrap();
                    dynamic.push(call.interface.declaration.clone());
                }
                (Opcode::MakeInterface, _) => panic!("unexpected cursor erasure in {name}"),
                _ => {}
            }
        }
        (direct, dynamic)
    };
    let (static_calls, dynamic) = calls("forwarded");
    assert!(dynamic.is_empty());
    let [outer, pull, nested, again] = static_calls.as_slice() else {
        panic!("expected one conversion and one pull site per loop")
    };
    assert_ne!(outer, nested);
    assert_eq!(pull, again);
    let next = verified.function(*pull).unwrap();
    assert_eq!(next.identity.declaration.name(), Some("next"));
    for open in [outer, nested] {
        let body = verified.function(*open).unwrap();
        assert_eq!(body.identity.declaration.name(), Some("iter"));
        assert_eq!(
            next.signature.params.as_slice(),
            slice::from_ref(&body.signature.result)
        );
    }
    assert_eq!(
        calls("closed"),
        (vec![*pull], vec![Protocol::Iterable.definition()])
    );
    assert_eq!(calls("inherited"), calls("closed"));
    let (identity, dynamic) = calls("erased");
    assert_eq!(dynamic, [Protocol::Iterator.definition()]);
    assert_eq!(identity.len(), 1);
    let body = verified.function(identity[0]).unwrap();
    assert_eq!(body.identity.declaration.name(), Some("iter"));
    assert!(
        verified
            .instructions(identity[0])
            .unwrap()
            .iter()
            .all(|op| op.opcode != Opcode::MakeInterface)
    );

    run_stripped(&bytes, &cancel, path);
    covered("calls", path);
}

#[test]
fn a_chain_erases_only_the_explicit_iterator_source() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let path = "language/iteration_traits/ordinary/iterable_defaults_chain_on_containers_generic_custom_and_interface_receivers.kgr";
    let image = build(&session, &format!("memory://{path}"), &input(path));
    let bytes = image.to_bytes(&cancel).unwrap();
    let verified = load(&bytes, &cancel);
    let mut concrete = Vec::new();
    let mut erased = 0;
    for (index, body) in verified.program().functions.iter().enumerate() {
        let name = body.identity.declaration.name();
        if body.identity.module() != &Protocol::Iterator.module() && name != Some("sum") {
            continue;
        }
        let caller = FunctionRef::new(index);
        let ops = verified.instructions(caller).unwrap();
        assert!(ops.iter().all(|op| op.opcode != Opcode::MakeInterface));
        let mapped = body
            .signature
            .params
            .first()
            .and_then(|ty| match ty.kind() {
                TyKind::Struct(adapter)
                    if name == Some("next")
                        && adapter.declaration.name() == Some("MapIterator") =>
                {
                    Some(&adapter.arguments[0])
                }
                _ => None,
            });
        let mut pulls = 0;
        for op in ops {
            match (mapped, op.operands) {
                (Some(source), Operands::CallInterface { contract, .. }) => {
                    let call = verified.interface_call(caller, contract).unwrap();
                    assert_eq!(call.interface.declaration, Protocol::Iterator.definition());
                    assert!(matches!(source.kind(), TyKind::Trait(ty) if ty == &call.interface));
                    erased += 1;
                    pulls += 1;
                }
                (None, Operands::CallInterface { .. }) => panic!("unexpected dispatch in {name:?}"),
                (Some(source), Operands::CallDirect { target, .. }) => {
                    let next = verified
                        .function(FunctionRef::new(target as usize))
                        .unwrap();
                    assert_eq!(next.identity.declaration.name(), Some("next"));
                    assert_eq!(next.signature.params.as_slice(), slice::from_ref(source));
                    let TyKind::Struct(ty) = source.kind() else {
                        panic!("expected a concrete upstream cursor")
                    };
                    concrete.push(ty.declaration.name().unwrap());
                    pulls += 1;
                }
                _ => {}
            }
        }
        if mapped.is_some() {
            assert_eq!(pulls, 1);
            assert!(ops.iter().any(|op| op.opcode == Opcode::CallClosure));
        }
    }
    concrete.sort_unstable();
    assert_eq!(
        concrete,
        ["ArrayCursor", "Cursor", "RangeCursor", "VecIter"]
    );
    assert_eq!(erased, 1);
    run_stripped(&bytes, &cancel, path);
    covered("calls", path);
}

fn run_stripped(bytes: &[u8], cancel: &CancellationToken, path: &str) {
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), cancel)
            .unwrap()
            .into_engine()
    }) {
        let executable = engine.link(load(bytes, cancel), cancel).unwrap();
        let mut actor = executable.runtime(Default::default());
        assert_eq!(
            actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
            Some(42)
        );
        stripped_route(path, jit, actor.jit_entries() > 0);
    }
}
