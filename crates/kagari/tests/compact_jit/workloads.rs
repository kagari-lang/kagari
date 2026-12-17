use super::{EXECUTION_CANCELLATION, counted_entries, release_lowering, warm_inline_call};
use kagari::engine::{
    source::{prepare, standard},
    with_jit,
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_stdlib::io;

const ARITHMETIC: &str = include_str!("../../../../benchmarks/suites/matched/arithmetic.kgr");
const BRANCHES: &str = include_str!("../../../../benchmarks/suites/matched/branches.kgr");
const CALLS: &str = include_str!("../../../../benchmarks/suites/matched/calls.kgr");
const FIBONACCI: &str = include_str!("../../../../benchmarks/suites/matched/fibonacci.kgr");
const FORMS: &str = include_str!("../../../../benchmarks/suites/matched/source_forms.kgr");
const CONTROL: &str = include_str!("../../../../benchmarks/suites/matched/micro_ops/control.kgr");

#[test]
fn benchmark_observation_preserves_native_call_routes() {
    let cancel = CancellationToken::default();
    // Use the benchmark's Std source profile so its implicit imports are unchanged.
    let (session, engine) = standard(io::bindings(|_, _| Ok(())), None, &cancel).unwrap();
    let engine = with_jit(engine).unwrap().require_jit_entry();
    let lowering = release_lowering(&cancel);

    for (name, source, n, expected, entries) in [
        ("arithmetic", ARITHMETIC, 200, 9327, 2),
        ("branches", BRANCHES, 32, 1126, 2),
        ("calls", CALLS, 128, 88_721, 130), // main + run + 128 mix calls
        ("fibonacci", FIBONACCI, 8, 21, 68), // main + 67 fib calls (including base cases)
    ] {
        let source = source.replace("__N__", &n.to_string());
        let checked = session
            .compile_source(SourceFile::new("memory:///jit-benchmark.kgr", source))
            .unwrap_or_else(|error| panic!("check {name}: {error}"));
        let product =
            prepare(&checked, &lowering).unwrap_or_else(|error| panic!("prepare {name}: {error}"));
        let program = engine
            .link(product, &cancel)
            .unwrap_or_else(|error| panic!("link {name}: {error}"));
        if name != "fibonacci" {
            // The loop can expand even before a child has grown Scratch.
            let mut cold = program.runtime(Default::default());
            assert_eq!(
                cold.run_entry(&cancel).unwrap().scalar::<i32>(),
                Some(expected),
                "{name}"
            );
            assert_eq!(cold.jit_entries(), 1, "{name}");
        }
        let mut baseline = program.runtime(Default::default());
        baseline.set_public_jit_entries(true);
        assert_eq!(
            baseline.run_entry(&cancel).unwrap().scalar::<i32>(),
            Some(expected)
        );
        assert_eq!(baseline.jit_entries(), entries);
        let mut actor = program.runtime(Default::default());
        actor.start_backend_observation();
        let result = actor
            .run_entry(&cancel)
            .unwrap_or_else(|error| panic!("run {name}: {error}"));

        assert_eq!(result.scalar::<i32>(), Some(expected), "{name}");
        let mut control = program.runtime(Default::default());
        assert_eq!(
            control.run_entry(&cancel).unwrap().scalar::<i32>(),
            Some(expected)
        );
        assert_eq!(actor.jit_entries(), control.jit_entries(), "{name}");
        // The first run may grow scratch. Observation and its control must
        // enter the same number of physical bodies, with no interpretation.
        let transfers = match (name, EXECUTION_CANCELLATION) {
            ("fibonacci", false) => 16,
            ("fibonacci", true) => 22,
            _ => 1,
        };
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(
            (counts.interpreted, counts.jit, counts.aot),
            (0, transfers, 0)
        );
        if name == "fibonacci" {
            let before = actor.jit_entries();
            let result = actor.run_entry(&cancel).unwrap();
            assert_eq!(result.scalar::<i32>(), Some(expected));
            // Main and fib(8), then 8 visits at depth 3 and 12 at depth 6.
            let warm_entries = counted_entries(1, 22);
            assert_eq!(actor.jit_entries() - before, warm_entries, "{name}");
        }
        if name == "calls" {
            let before = actor.jit_entries();
            let result = actor.run_entry(&cancel).unwrap();
            assert_eq!(result.scalar::<i32>(), Some(expected));
            // The warmed main expands run and the nested mix calls.
            let physical = 1;
            assert_eq!(actor.jit_entries() - before, physical, "{name}");
        }
    }

    // These suites expose public named functions rather than main. Keep their
    // callees unchanged; omit source forms that require the bench-only provider.
    let (_, forms) = FORMS.split_once("use core::ops::Add;").unwrap();
    let (callees, _) = forms.split_once("\ntrait Step").unwrap();
    let (_, forms) = forms.split_once("pub fn helper()").unwrap();
    let (forms, _) = forms.split_once("\npub fn interface").unwrap();
    let forms = format!("use core::ops::Add;{callees}\npub fn helper(){forms}");
    let (checked_forms, control) = (
        session
            .compile_source(SourceFile::new("memory:///jit-call-forms.kgr", forms))
            .unwrap(),
        session
            .compile_source(SourceFile::new(
                "memory:///jit-control.kgr",
                CONTROL.replace("__N__", "100"),
            ))
            .unwrap(),
    );
    let (mut state, mut sum) = (1, 0);
    for _ in 0..5000 {
        state = (state * 3 + 7) % 251;
        sum += state;
    }
    let engine = with_jit(
        standard(io::bindings(|_, _| Ok(())), None, &cancel)
            .unwrap()
            .1,
    )
    .unwrap();
    for (product, cases) in [
        (
            prepare(&checked_forms, &lowering).unwrap(),
            [("helper", sum, 5001), ("concrete_generic", sum, 5001)],
        ),
        (
            prepare(&control, &lowering).unwrap(),
            [
                ("tail_recursion", 5050, 2),
                ("call_multi_arg_scalar", 1300, 101),
            ],
        ),
    ] {
        let program = engine.link(product, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        for (name, expected, entries) in cases {
            let function = program.bind::<(), i32>(name).unwrap();
            // The observer records each actual frame and warms both banks.
            // Private calls can reduce the recurrence and discard unused arguments.
            let physical = if matches!(
                name,
                "helper" | "concrete_generic" | "call_multi_arg_scalar"
            ) {
                warm_inline_call(&mut actor, function, &cancel, name, expected, entries);
                // Each direct scalar leaf retains its own call poll.
                1
            } else {
                entries
            };
            let before = actor.jit_entries();
            assert_eq!(
                actor.call_with_cancel(function, (), &cancel).unwrap(),
                expected,
                "{name}"
            );
            assert_eq!(actor.jit_entries() - before, physical, "{name}");
        }
    }
}
