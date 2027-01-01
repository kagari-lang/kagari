//! O1 architecture baseline; run with the JIT backend and standard library.
//! `cargo run -p kagari --example architecture_baseline --features stdlib,jit`
//! Timings include the counting allocator's atomic bookkeeping overhead.
mod memory;

use kagari::{
    JitMode,
    engine::{
        source::{SourceSession, export},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::source::{admission::CheckedCompilation, program::lower_program};
use kagari_mir::verify::verify_mir;
use kagari_runtime::compact::Engine;
use kagari_sema::db::SemanticDb;
use kagari_source::{
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_stdlib::portable;
use memory::{CountingAllocator, live_bytes};
use std::{hint::black_box, time::Instant};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
const SOURCE: &str = "fn main() -> i32 { 40 + 2 }";

fn sample(mut action: impl FnMut(), label: &str, count: usize) {
    action();
    let mut times = Vec::with_capacity(count);
    for _ in 0..count {
        let start = Instant::now();
        action();
        times.push(start.elapsed().as_nanos());
    }
    times.sort_unstable();
    println!(
        "{label}: median_ns={} min_ns={} max_ns={} samples={count}",
        times[count / 2],
        times[0],
        times[count - 1]
    );
}

fn decode(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (verified, attachment) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    verified
}

fn sharing(engine: &Engine, bytes: &[u8], count: usize, shared: bool, cancel: &CancellationToken) {
    let mut actors = Vec::with_capacity(count);
    let before = live_bytes();
    let program = shared.then(|| engine.link(decode(bytes, cancel), cancel).unwrap());
    for _ in 0..count {
        let actor = match &program {
            Some(program) => program.runtime(Default::default()),
            None => engine
                .link(decode(bytes, cancel), cancel)
                .unwrap()
                .runtime(Default::default()),
        };
        actors.push(actor);
    }
    let bytes = live_bytes() - before;
    for actor in &mut actors {
        assert_eq!(
            actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
            Some(42)
        );
    }
    println!("retained_rust_heap_bytes={bytes} actors={count} shared_program={shared}");
    black_box((&program, &actors));
}

fn main() {
    let cancel = CancellationToken::default();
    let emit = || {
        let session = SourceSession::standard(None, &cancel).unwrap();
        let checked = session
            .compile_source(SourceFile::new("baseline.kgr", SOURCE))
            .unwrap();
        export(&checked, Default::default()).unwrap()
    };
    sample(
        || {
            black_box(emit());
        },
        "cold_source_session_to_artifact",
        21,
    );
    // Measure diagnostic MIR analysis on the provider-free scalar body.
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("baseline.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir_program = lower_program(&input, &Default::default()).unwrap();
    let mir = mir_program
        .modules()
        .iter()
        .find(|module| &module.identity == mir_program.root())
        .unwrap();
    let mut analysis_times = Vec::new();
    for _ in 0..101 {
        let raw = mir.clone().into_unverified();
        let start = Instant::now();
        let verified = verify_mir(raw, &Default::default()).unwrap();
        analysis_times.push(start.elapsed().as_nanos());
        black_box(verified);
    }
    analysis_times.sort_unstable();
    println!(
        "mir_verify_analysis_median_ns={} samples=101 clone_excluded=true",
        analysis_times[50]
    );
    let bytes = emit().to_bytes(&cancel).unwrap();
    println!("artifact_bytes={}", bytes.len());
    sample(
        || {
            black_box(decode(&bytes, &cancel));
        },
        "decode_and_verify_bytecode",
        101,
    );
    let install_engine = || {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    };
    let engine = install_engine();
    let mut products_to_link: Vec<_> = (0..102).map(|_| decode(&bytes, &cancel)).collect();
    sample(
        || {
            black_box(
                engine
                    .link(products_to_link.pop().unwrap(), &cancel)
                    .unwrap(),
            );
        },
        "link_verified_program",
        101,
    );
    let interpreted = engine.link(decode(&bytes, &cancel), &cancel).unwrap();
    sample(
        || {
            black_box(interpreted.runtime(Default::default()));
        },
        "new_actor_on_linked_program",
        101,
    );

    let jit_engine = with_jit(install_engine(), JitMode::Eager)
        .unwrap()
        .require_jit_entry();
    let mut products = Vec::with_capacity(22);
    // Linking consumes the verified inputs. Exclude their transient storage
    // from the retained-program delta while still keeping decoding off the clock.
    let before_native = live_bytes();
    let mut products_to_compile: Vec<_> = (0..22).map(|_| decode(&bytes, &cancel)).collect();
    sample(
        || {
            products.push(
                jit_engine
                    .link(products_to_compile.pop().unwrap(), &cancel)
                    .unwrap(),
            )
        },
        "compile_and_link_native_entry",
        21,
    );
    drop(products_to_compile);
    let live = live_bytes() - before_native;
    println!(
        "native_programs={} retained_rust_heap_bytes={live} executable_mappings_excluded=true",
        products.len()
    );
    let native = products.pop().unwrap();
    drop(products);
    for (label, program, expected_jit_entries) in [
        ("interpreter_entry", interpreted, 0),
        ("native_entry", native, 10_002),
    ] {
        let mut actor = program.runtime(Default::default());
        let mut checksum = 0;
        sample(
            || {
                let value = actor
                    .run_entry_with_cancel(&cancel)
                    .unwrap()
                    .scalar::<i32>()
                    .unwrap();
                assert_eq!(value, 42);
                checksum += value;
                black_box(value);
            },
            label,
            10_001,
        );
        assert_eq!(checksum, 42 * 10_002);
        assert_eq!(actor.jit_entries(), expected_jit_entries);
    }
    for count in [1, 8, 32] {
        sharing(&engine, &bytes, count, true, &cancel);
        sharing(&engine, &bytes, count, false, &cancel);
    }
}
