//! Manual setup and actor construction attribution for an installed Compact program.
//! Run release binaries on a quiet host when collecting timing samples.
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::{Engine, Program, Runtime};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use std::{env, hint::black_box, time::Instant};

const BATCH: usize = 128;
const SAMPLES: usize = 11;
const ENTRY: &str = include_str!("../../../benchmarks/lua-comparison/workloads/entry.kgr");
const CALLS: &str = include_str!("../../../benchmarks/lua-comparison/workloads/calls.kgr");

fn setup<T>(phase: &str, route: &str, create: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = black_box(create());
    println!("{phase},{route},first,1,0,{}", start.elapsed().as_nanos());
    value
}

fn load(engine: &Engine, route: &str, bytes: &[u8], cancel: &CancellationToken) -> Program {
    let verified = setup("artifact_decode_verify", route, || {
        CompactArtifact::from_bytes(bytes, cancel)
            .unwrap()
            .into_parts()
            .0
    });
    setup("program_link", route, || {
        engine.link(verified, cancel).unwrap()
    })
}

fn measure(route: &str, create: &dyn Fn() -> Runtime, expected: i32, cancel: &CancellationToken) {
    let mut first = setup("actor_init", route, create);
    assert_eq!(
        first.run_entry(cancel).unwrap().scalar::<i32>(),
        Some(expected)
    );
    drop(first);
    for _ in 0..3 {
        drop(black_box(create()));
    }
    for sample in 0..SAMPLES {
        let mut elapsed = 0;
        for _ in 0..BATCH {
            let start = Instant::now();
            let actor = black_box(create());
            elapsed += start.elapsed().as_nanos();
            drop(actor);
        }
        println!("actor_init,{route},warm,{BATCH},{sample},{elapsed}");
    }
}

fn main() {
    let mut reverse = false;
    let mut compiled = false;
    for argument in env::args().skip(1) {
        match argument.as_str() {
            "--reverse" if !reverse => reverse = true,
            "--compiled" if !compiled => compiled = true,
            _ => panic!("expected unique --reverse or --compiled"),
        }
    }
    let (workload, text, expected) = if compiled {
        let expected = (0..10000_i32).map(|i| ((i % 97) * 17 + 13) % 65521).sum();
        ("calls", CALLS.replace("__N__", "10000"), expected)
    } else {
        ("entry", ENTRY.to_owned(), 42)
    };
    let cancel = CancellationToken::default();
    println!("phase,route,state,batch,sample,ns");
    let source = setup("source_session", workload, || {
        SourceSession::standard(None, &cancel).unwrap()
    });
    let engine = setup("provider_install", workload, || {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    });
    let file = SourceFile::new(format!("benchmark_{workload}.kgr"), text);
    let checked = setup("source_check", workload, || {
        source.compile_source(file).unwrap()
    });
    let bytes = setup("artifact_export", workload, || {
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    });
    let dedicated = load(&engine, "linked_dedicated", &bytes, &cancel);
    let shared_program = load(&engine, "shared_actor", &bytes, &cancel);
    let shared = setup("publication_init", "shared_actor", || {
        shared_program.into_shared()
    });
    let mut routes: [(&str, &dyn Fn() -> Runtime); 2] = [
        ("linked_dedicated", &|| {
            dedicated.runtime(Default::default())
        }),
        ("shared_actor", &|| shared.runtime(Default::default())),
    ];
    if reverse {
        routes.reverse();
    }
    for (route, create) in routes {
        measure(route, create, expected, &cancel);
    }
}
