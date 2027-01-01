//! Interpreter-only comparison of three Native provider boundaries.
//! Run each build in fresh processes and pair per-process medians.
use std::{env, hint::black_box, time::Instant};

use kagari::engine::source;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::StringRoot;
use kagari_source::source::SourceFile;
use kagari_stdlib::io;

const WARMUPS: usize = 3;
const SAMPLES: usize = 11;
const CALLS: i64 = 16_384;
const ELEMENTS: i32 = 256;
const KEYS: usize = 64;

fn timed<T>(sample: Option<usize>, name: &str, operation: impl FnOnce() -> T) -> T {
    let Some(sample) = sample else {
        return operation();
    };
    let start = Instant::now();
    let result = black_box(operation());
    let ns = start.elapsed().as_nanos();
    if let Some(index) = sample.checked_sub(WARMUPS) {
        println!("execute,{name},{index},{ns}");
    }
    result
}

fn expected_gcd_sum() -> u64 {
    (0..CALLS as u64)
        .map(|mut a| {
            let mut b = 2520;
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        })
        .sum()
}

fn document() -> String {
    // Already in canonical key order so the input is also our byte oracle.
    let entries: Vec<_> = (0..KEYS)
        .map(|i| format!(r#""k{i:03}":[{i},true,null,{{"id":{i},"name":"雪{i}"}}]"#))
        .collect();
    format!("{{{}}}", entries.join(","))
}

fn main() {
    let mut args = env::args().skip(1);
    let check = match args.next().as_deref() {
        None => false,
        Some("--check") if args.next().is_none() => true,
        _ => panic!("expected [--check]"),
    };
    if !check {
        println!("phase,workload,sample,ns");
    }
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let sink = io::bindings(|_, _| panic!("unexpected script output"));
    let (session, engine) = source::standard(sink, None, &cancel).unwrap();
    let file = SourceFile::new(
        "native_pilot.kgr",
        include_str!("../../suites/matched/native_pilot.kgr"),
    );
    let checked = session.compile_source(file).unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    if !check {
        println!("setup,compile,0,{}", start.elapsed().as_nanos());
    }
    let start = Instant::now();
    let (verified, text) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(text.is_none());
    let program = engine.link(verified, &cancel).unwrap();
    if !check {
        println!("setup,verify_link,0,{}", start.elapsed().as_nanos());
    }

    let gcd = program.bind::<(i64,), u64>("sum_gcd").unwrap();
    let lerp = program.bind::<(i64,), f64>("sum_lerp").unwrap();
    let prepare_sort = program.bind::<(i32,), ()>("prepare_sort").unwrap();
    let sort = program.bind::<(), ()>("sort_values").unwrap();
    let at = program.bind::<(u64,), i32>("sorted_at").unwrap();
    let parse = program.bind::<(StringRoot,), bool>("read_json").unwrap();
    let stringify = program.bind::<(), StringRoot>("write_json").unwrap();
    let mut runtime = program.runtime(Default::default());
    let sum = expected_gcd_sum();
    let half_sum = (CALLS * (CALLS - 1)) as f64 / 4.0;
    let mut sorted: Vec<_> = (0..ELEMENTS).collect();
    sorted.sort_by_key(|x| x % 17);
    let json = document();
    let input = runtime.root_string_with_cancel(&json, &cancel).unwrap();

    let rounds = if check { 1 } else { WARMUPS + SAMPLES };
    for round in 0..rounds {
        let sample = (!check).then_some(round);
        let actual = timed(sample, "math_gcd", || {
            runtime.call_with_cancel(gcd, (CALLS,), &cancel)
        })
        .unwrap();
        assert_eq!(actual, sum);
        let actual = timed(sample, "math_lerp", || {
            runtime.call_with_cancel(lerp, (CALLS,), &cancel)
        })
        .unwrap();
        assert_eq!(actual.to_bits(), half_sum.to_bits());
        runtime
            .call_with_cancel(prepare_sort, (ELEMENTS,), &cancel)
            .unwrap();
        timed(sample, "vec_sort_by", || {
            runtime.call_with_cancel(sort, (), &cancel)
        })
        .unwrap();
        for (index, &value) in sorted.iter().enumerate() {
            assert_eq!(
                runtime
                    .call_with_cancel(at, (index as u64,), &cancel)
                    .unwrap(),
                value
            );
        }
        let parsed = timed(sample, "json_parse", || {
            runtime.call_with_cancel(parse, (&input,), &cancel)
        })
        .unwrap();
        assert!(parsed);
        let output = timed(sample, "json_stringify", || {
            runtime.call_with_cancel(stringify, (), &cancel)
        })
        .unwrap();
        assert_eq!(runtime.borrow(&output).unwrap(), json);
    }
    if check {
        println!("verified,math_gcd,math_lerp,vec_sort_by,json_parse,json_stringify");
    }
}
