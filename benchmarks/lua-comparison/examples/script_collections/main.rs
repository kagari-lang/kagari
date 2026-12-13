//! Compare scalar collection algorithms without changing the production backend.
use std::{
    collections::HashMap,
    env,
    hash::{BuildHasherDefault, DefaultHasher},
    hint::black_box,
    time::Instant,
};

use kagari::engine::{source, with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::{Program, Runtime};
use kagari_source::source::SourceFile;
use kagari_stdlib::io;
use mlua::{Function, Lua};

const N: i32 = 1000;
const FILL: i32 = 1;
const HIT: i32 = 2;
const REPLACE: i32 = 4;
const GROW: i32 = 5;
const REUSE: i32 = 6;

#[derive(Clone, Copy)]
struct Case {
    entry: &'static str,
    phase: &'static str,
    mode: i32,
    input: i32,
    expected: i32,
}

fn cases() -> Vec<Case> {
    let sum = (0..N).map(|i| i % 97).sum::<i32>();
    let mut cases = Vec::new();
    for entry in ["vec_std", "vec_array", "vec_methods", "vec_expanded"] {
        for (mode, phase) in [(0, "reserved"), (1, "grow"), (2, "optional")] {
            if (mode != 0 && entry == "vec_array") || (mode == 2 && entry == "vec_expanded") {
                continue;
            }
            cases.push(Case {
                entry,
                phase,
                mode,
                input: N,
                expected: sum * 3 + N,
            });
        }
    }
    for entry in ["map_std", "map_open", "map_chain", "map_expanded"] {
        for (mode, phase, input, expected) in [
            (0, "full", 17, sum + N),
            (0, "clustered", 8, sum + N),
            (HIT, "hit", 17, sum),
            (HIT, "cluster_hit", 8, sum),
            (3, "miss", 17, -N),
            (REPLACE, "replace", 17, N),
            (GROW, "grow", 17, sum + N),
        ] {
            if mode != GROW || entry == "map_open" {
                cases.push(Case {
                    entry,
                    phase,
                    mode,
                    input,
                    expected,
                });
            }
        }
    }
    for (entry, mode, phase) in [
        ("map_hashed", 0, "full"),
        ("map_hashed", GROW, "grow"),
        ("map_std", REUSE, "reuse"),
    ] {
        cases.push(Case {
            entry,
            phase,
            mode,
            input: 17,
            expected: sum + N,
        });
    }
    cases
}

// Compiled whole-loop control, not a Kagari storage implementation.
fn rust_map() -> i32 {
    let mut map = HashMap::<i32, i32, BuildHasherDefault<DefaultHasher>>::default();
    let n = black_box(N);
    for i in 0..n {
        map.insert(i * 17 + 1, i % 97);
    }
    for i in 0..n {
        let key = i * 17 + 1;
        let value = map.get(&key).copied().unwrap_or(-1);
        map.insert(black_box(key), value + 1);
    }
    (0..n)
        .map(|i| map.get(&(i * 17 + 1)).copied().unwrap_or(-1))
        .sum()
}

fn sample(label: &str, expected: i32, mut action: impl FnMut() -> i32) {
    for _ in 0..3 {
        assert_eq!(action(), expected, "{label}");
    }
    let mut samples = [0; 11];
    for ns in &mut samples {
        let start = Instant::now();
        let value = black_box(action());
        *ns = start.elapsed().as_nanos();
        assert_eq!(value, expected, "{label}");
    }
    samples.sort_unstable();
    println!("{label},{},{}", samples[5], expected);
}

fn run(program: &Program, jit: bool, case: Case, cancel: &CancellationToken) {
    let Case {
        entry,
        phase,
        mode,
        input,
        expected,
    } = case;
    let function = program.bind::<(i32, i32), i32>(entry).unwrap();
    let mut vm = program.runtime(Default::default());
    let invoke = |vm: &mut Runtime, mode| vm.call(function, (mode, input), cancel).unwrap();
    if matches!(mode, HIT..=REPLACE | REUSE) && entry.starts_with("map_") {
        assert_eq!(invoke(&mut vm, FILL), N);
        assert_eq!(invoke(&mut vm, HIT), (0..N).map(|i| i % 97).sum::<i32>());
    }
    vm.start_backend_observation();
    assert_eq!(invoke(&mut vm, mode), expected, "{entry} {phase}");
    let counts = vm.take_backend_observation().unwrap();
    assert_eq!(counts.aot, 0);
    let backend = match (jit, counts.jit, counts.interpreted) {
        (false, 0, 1..) => "vm",
        (true, 1.., 0) => "jit",
        (true, 1.., 1..) => "mixed",
        (true, 0, 1..) => "fallback",
        _ => panic!("unexpected backend for {entry}"),
    };
    let label = format!(
        "{entry},{phase},{backend},{},{}",
        counts.interpreted, counts.jit
    );
    sample(&label, expected, || invoke(&mut vm, mode));
    if mode == REPLACE {
        assert_eq!(invoke(&mut vm, HIT), (1..=N).sum::<i32>());
    }
}

fn main() {
    let reverse = match env::args().nth(1).as_deref() {
        None => false,
        Some("--reverse") => true,
        _ => panic!("expected [--reverse]"),
    };
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let (sdk, engine) = source::standard(
        io::bindings(|_, _| panic!("unexpected output")),
        None,
        &cancel,
    )
    .unwrap();
    let text = concat!(include_str!("maps.kgr"), "\n", include_str!("vectors.kgr"));
    let checked = sdk
        .compile_source(SourceFile::new("collections.kgr", text))
        .unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let verify = || {
        CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts()
            .0
    };
    let vm = engine.link(verify(), &cancel).unwrap();
    let setup = start.elapsed();
    let start = Instant::now();
    let jit = with_jit(engine).unwrap().link(verify(), &cancel).unwrap();
    eprintln!(
        "SDK through VM link {setup:?}; JIT setup and link {:?}; native bytes {}",
        start.elapsed(),
        jit.native_code_bytes()
    );
    let mut cases = cases();
    let mut programs = [(&vm, false), (&jit, true)];
    if reverse {
        cases.reverse();
        programs.reverse();
    }
    println!("entry,phase,backend,vm_frames,jit_frames,median_ns,checksum");
    for case in cases {
        for (program, jit) in programs {
            run(program, jit, case, &cancel);
        }
    }
    sample(
        "map,full,rust,0,0",
        (0..N).map(|i| i % 97 + 1).sum(),
        rust_map,
    );
    let lua = Lua::new();
    for (name, text, expected) in [
        (
            "vec",
            include_str!("../../workloads/arrays.lua"),
            (0..N).map(|i| i % 97 * 3 + 1).sum(),
        ),
        (
            "map",
            include_str!("../../workloads/maps.lua"),
            (0..N).map(|i| i % 97 + 1).sum(),
        ),
    ] {
        let function: Function = lua
            .load(text.replace("__N__", &N.to_string()))
            .eval()
            .unwrap();
        sample(&format!("{name},full,lua54,0,0"), expected, || {
            function.call(()).unwrap()
        });
    }
}
