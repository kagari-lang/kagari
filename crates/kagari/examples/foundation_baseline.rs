//! Reproducible foundation throughput and code-sharing baseline.
//! Run with `cargo run --release -p kagari --example foundation_baseline --features stdlib`.
use std::{hint::black_box, time::Instant};

use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_source::{source::SourceFile, source_database::SourceLayer};
use kagari_stdlib::portable;

fn main() {
    let cancel = CancellationToken::default();
    let mut source = String::new();
    for index in 0..32 {
        source.push_str(&format!("fn f{index}() -> i32 {{ {index} }}\n"));
    }
    source.push_str("fn main() -> i32 { f31() }\n");

    let mut compile_samples = Vec::new();
    for _ in 0..5 {
        let session = SourceSession::standard(None, &cancel).unwrap();
        let start = Instant::now();
        let checked = session
            .compile_source(SourceFile::new("baseline.kgr", source.clone()))
            .unwrap();
        let artifact = export(&checked, Default::default()).unwrap();
        black_box(artifact);
        compile_samples.push(start.elapsed().as_micros());
    }
    compile_samples.sort_unstable();
    println!(
        "compile_us={compile_samples:?} median_us={}",
        compile_samples[2]
    );

    let session = SourceSession::standard(None, &cancel).unwrap();
    session
        .set_source("baseline.kgr", source.clone(), SourceLayer::Base)
        .unwrap();
    let _first = session
        .analyze(session.source_snapshot(), &Default::default())
        .unwrap();
    let edited = source.replacen("fn f0() -> i32 { 0 }", "fn f0() -> i32 { 100 }", 1);
    session
        .set_source("baseline.kgr", edited, SourceLayer::Overlay)
        .unwrap();
    let start = Instant::now();
    let _second = session
        .analyze(session.source_snapshot(), &Default::default())
        .unwrap();
    let edit_us = start.elapsed().as_micros();
    println!("edit_analysis_us={edit_us}");

    let checked = session
        .compile_source(SourceFile::new("baseline.kgr", source))
        .unwrap();
    let artifact = export(&checked, Default::default()).unwrap();
    let code_image_bytes = artifact.to_bytes(&cancel).unwrap().len();
    let (verified, _) = artifact.into_parts();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(verified, &cancel).unwrap().into_shared();
    let mut vm = program.runtime(Default::default());
    let mut sibling = program.runtime(Default::default());
    let entry = sibling
        .run_entry_with_cancel(&cancel)
        .unwrap()
        .scalar::<i32>();
    assert_eq!(entry, Some(31));
    println!("code_image_bytes={code_image_bytes}");

    const CALLS: u32 = 10_000;
    for _ in 0..100 {
        black_box(vm.run_entry_with_cancel(&cancel).unwrap().scalar::<i32>());
    }
    let start = Instant::now();
    let mut checksum = 0_i64;
    for _ in 0..CALLS {
        let value = vm
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>()
            .expect("benchmark entry returns i32");
        checksum += i64::from(value);
    }
    println!(
        "root_plus_one_internal_call_ns={} calls={CALLS} checksum={checksum}",
        start.elapsed().as_nanos() / u128::from(CALLS)
    );
    assert_eq!(checksum, i64::from(CALLS) * 31);
}
