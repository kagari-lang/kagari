//! Warm interpreted calls. One fresh process per debugger configuration.
#[cfg(feature = "debugger")]
mod control;

use std::{env, hint::black_box, time::Instant};

use kagari::{
    ArtifactInput, Engine, Runtime, TypedFunc,
    engine::source::{ArtifactOptions, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;

const FILE: &str = "memory:///debugger_matrix.kgr";
const SOURCE: &str = include_str!("loop.kgr");
const N: i32 = 4096;
const SUM: i32 = N * (N - 1) / 2;
const WARMUPS: usize = 3;
const SAMPLES: usize = 11;
const CALLS: usize = 16;

type Entry = TypedFunc<(i32,), i32>;

fn invoke(actor: &mut Runtime, entry: Entry) {
    let value = actor.call(entry, (black_box(N),)).unwrap();
    assert_eq!(value, SUM + 23);
}

fn measure(mut actor: Runtime, entry: Entry, batches: usize) {
    let mut samples = Vec::with_capacity(SAMPLES);
    for batch in 0..batches {
        let start = Instant::now();
        for _ in 0..CALLS {
            invoke(&mut actor, entry);
        }
        let elapsed = start.elapsed();
        if batch >= WARMUPS {
            samples.push(elapsed.as_nanos());
        }
    }
    for (sample, ns) in samples.iter().enumerate() {
        println!("execute,{sample},{CALLS},{ns}");
    }
}

fn run(case: &str, batches: usize) {
    let start = Instant::now();
    let engine = Engine::builder().build().unwrap();
    let session = engine.source_session(None).unwrap();
    let checked = session
        .compile_source(SourceFile::new(FILE, SOURCE))
        .unwrap();
    let options = ArtifactOptions::default()
        .debuggable()
        .with_overflow_checks(true);
    let bytes = export(&checked, options)
        .unwrap()
        .to_bytes(&CancellationToken::default())
        .unwrap();
    println!("compile,0,1,{}", start.elapsed().as_nanos());

    let start = Instant::now();
    let program = engine
        .load(ArtifactInput::bytes(&bytes).debuggable())
        .unwrap();
    assert!(program.overflow_checks());
    let entry = program.bind::<(i32,), i32>("run").unwrap();
    let mut actor = program.actor();
    println!("load,0,1,{}", start.elapsed().as_nanos());
    // Force the cold static and its array before installing any breakpoint.
    invoke(&mut actor, entry);
    match case {
        #[cfg(not(feature = "debugger"))]
        "off" => measure(actor, entry, batches),
        #[cfg(not(feature = "debugger"))]
        _ => panic!("feature-off worker only supports off"),
        #[cfg(feature = "debugger")]
        "disabled" => measure(actor, entry, batches),
        #[cfg(feature = "debugger")]
        _ => control::run(case, actor, entry, batches),
    }
}

fn main() {
    let case = env::args().nth(1).expect("expected a debugger matrix case");
    run(&case, WARMUPS + SAMPLES);
}

#[test]
fn matrix_contracts() {
    #[cfg(not(feature = "debugger"))]
    run("off", 1);
    #[cfg(feature = "debugger")]
    for case in [
        "disabled",
        "listening",
        "attached",
        "sparse",
        "step",
        "rules",
        "inspect",
    ] {
        run(case, 1);
    }
}
