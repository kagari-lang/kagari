//! Matched differential workloads; instruction observation is a separate run.
use crate::{
    Options,
    forms::{
        compile_native_fixture, emit_fixture, emit_native_fixture, lua_with_native_step,
        measure_pair, setup, warm_pair,
    },
    profile, verify_artifact,
};
use kagari_base::cancellation::CancellationToken;
use mlua::{Function, Table};
use std::{borrow::Cow, iter, time::Instant};

const SIZE: i32 = 5_000;
const MODULE: &str = "cost_module";
const KAGARI_FILE: &str = "cost_breakdown.kgr";
const LUA_FILE: &str = "cost_breakdown.lua";
const KAGARI: &str = include_str!("../suites/matched/cost_breakdown.kgr");
const LUA: &str = include_str!("../suites/matched/cost_breakdown.lua");
const CASES: &[&str] = &[
    "numeric_control",
    "numeric_casts",
    "numeric_bits",
    "array_control",
    "array_read",
    "array_write_read",
    "call_inline",
    "call_script",
    "call_closure",
    "call_host",
    "ref_inline",
    "ref_script",
];

fn recurrence() -> impl Iterator<Item = i32> {
    iter::successors(Some(1_i32), |&state| Some((state * 3 + 7).rem_euclid(251)))
        .skip(1)
        .take(SIZE as usize)
}

fn reference(name: &str) -> i32 {
    match name {
        "numeric_control" | "numeric_casts" | "call_inline" | "call_script" | "call_closure"
        | "call_host" => recurrence().sum(),
        "numeric_bits" => recurrence().map(|state| state ^ (state / 8)).sum(),
        "array_control" | "array_read" => {
            let (blocks, remainder) = (SIZE / 16, SIZE % 16);
            (0..SIZE).sum::<i32>() + blocks * (1..=16).sum::<i32>() + (1..=remainder).sum::<i32>()
        }
        "array_write_read" => SIZE * (SIZE - 1),
        "ref_inline" | "ref_script" => (SIZE / 2) * (62 + 68),
        _ => unreachable!("unknown cost workload"),
    }
}

pub(super) fn run(options: &Options) {
    let selected = options.profile.as_deref().map(|name| {
        let name = name.strip_prefix("cost_").unwrap_or(name);
        assert!(CASES.contains(&name), "unknown cost workload: {name}");
        name
    });
    emit_fixture(options.fixture_evidence, KAGARI_FILE, KAGARI);
    emit_fixture(options.fixture_evidence, LUA_FILE, LUA);
    emit_native_fixture(options.fixture_evidence);
    let text = selected.map_or(Cow::Borrowed(KAGARI), |name| {
        Cow::Owned(format!("{KAGARI}\nfn main() -> i32 {{ {name}() }}\n"))
    });
    let (engine, artifact) = compile_native_fixture(
        options.overflow_checks,
        "cost-breakdown",
        KAGARI_FILE,
        &text,
        |start| {
            setup("source_to_artifact", MODULE, SIZE, start);
        },
    );
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let verified = verify_artifact(&artifact, &cancel);
    setup("artifact_prepare", MODULE, SIZE, start);
    let start = Instant::now();
    let program = engine.link(verified, &cancel).expect("cost program link");
    setup("program_link", MODULE, SIZE, start);
    let start = Instant::now();
    let mut runtime = program.runtime(Default::default());
    setup("runtime_init", MODULE, SIZE, start);

    // Force lazy static initialization before any warmup, sample or observer.
    let prepare = program.bind::<(), u64>("prepare_arrays").unwrap();
    assert_eq!(runtime.call_with_cancel(prepare, (), &cancel).unwrap(), 1);
    let lua = lua_with_native_step();
    let exports: Table = lua.load(LUA).set_name(LUA_FILE).eval().unwrap();
    if let Some(name) = selected {
        let entry: Function = exports.get(name).unwrap();
        println!("PROFILE_WORKLOAD,cost_{name}");
        let expected = reference(name);
        profile::count_lua(&lua, &entry, expected);
        profile::count_entry(&mut runtime, expected);
        return;
    }

    let mut names = CASES.to_vec();
    if options.reverse {
        names.reverse();
    }
    for name in names {
        let entry: Function = exports.get(name).unwrap();
        let function = program.bind::<(), i32>(name).unwrap();
        let expected = reference(name);
        let label = format!("cost_{name}");
        let mut execute = |engine: &str| {
            if engine == "lua54" {
                entry.call::<i32>(()).unwrap()
            } else {
                runtime.call_with_cancel(function, (), &cancel).unwrap()
            }
        };
        warm_pair(options, &label, expected, &mut execute);
        measure_pair(options, &label, SIZE, expected, execute);
    }
}
