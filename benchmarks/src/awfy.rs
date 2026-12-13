//! One process per AWFY case and engine. Only the verified inner loop is timed.
use std::{env, fs, hint::black_box, path::Path, time::Instant};

use kagari::engine::with_jit;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::Limits;
use kagari_source::source::SourceFile;
use mlua::{Function, Lua, Result as LuaResult, Table};

use crate::{
    artifact::{benchmark_sdk, compile_artifact, run_entry, verify_artifact},
    comparison::{Backend, Case, Report, aot},
    profile,
};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn source(group: &str, helpers: &str, report: Report<'_>) -> SourceFile {
    let suite = Path::new(ROOT).join("suites/awfy");
    let mut text = String::new();
    for helper in helpers.split_whitespace() {
        text.push_str(&fs::read_to_string(suite.join(format!("som/{helper}.kgr"))).unwrap());
        text.push('\n');
    }
    let Report { name, size } = report;
    text.push_str(&fs::read_to_string(suite.join(group).join(format!("{name}.kgr"))).unwrap());
    text.push_str(&format!("\nfn main() -> i32 {{ run({size}) }}\n"));
    SourceFile::new(format!("{name}.kgr"), text)
}

fn measure(warmups: usize, samples: usize, mut invoke: impl FnMut() -> i32) {
    for _ in 0..warmups {
        assert_eq!(black_box(invoke()), 1);
    }
    for index in 0..samples {
        let start = Instant::now();
        let value = black_box(invoke());
        let ns = start.elapsed().as_nanos();
        assert_eq!(value, 1, "AWFY oracle");
        println!("SAMPLE,{index},{ns},{value}");
    }
    println!("OK");
}

fn lua(report: Report<'_>, warmups: usize, samples: usize) -> LuaResult<()> {
    let lua = Lua::new();
    let package = lua.globals().get::<Table>("package")?;
    package.set(
        "path",
        format!("{ROOT}/upstream/awfy/lua/?.lua").replace('\\', "/"),
    )?;
    package.set("cpath", "")?;
    let factory = lua.load("local name, n = ...; local b = require(name); return function() return b:inner_benchmark_loop(n) end").into_function()?;
    let run = factory.call::<Function>((report.name, report.size))?;
    if samples == 0 {
        assert!(run.call::<bool>(())?, "AWFY Lua oracle");
    }
    measure(warmups, samples, || {
        i32::from(run.call::<bool>(()).unwrap())
    });
    Ok(())
}

pub(super) fn run() {
    let mut args = env::args().skip(2);
    let mode = args.next().expect("AWFY mode");
    let name = args.next().expect("AWFY name");
    let manifest = include_str!("../suites/awfy/cases.csv");
    let row = manifest
        .lines()
        .skip(1)
        .find(|line| line.split(',').next() == Some(&name))
        .expect("unknown AWFY case");
    let [_, _, group, full, check, _, helpers]: [&str; 7] =
        row.split(',').collect::<Vec<_>>().try_into().unwrap();
    let scale = if mode == "profile" {
        "full".to_owned()
    } else {
        args.next().expect("AWFY scale")
    };
    let size = match scale.as_str() {
        "full" => full,
        "check" => check,
        _ => panic!("unknown AWFY scale"),
    }
    .parse()
    .unwrap();
    let report = Report { name: &name, size };
    let (warmups, samples) = match mode.as_str() {
        "vm" | "jit" | "aot" | "lua" => (
            args.next().unwrap().parse().unwrap(),
            args.next().unwrap().parse().unwrap(),
        ),
        _ => (0, 0),
    };
    if mode == "lua" {
        return lua(report, warmups, samples).expect("AWFY Lua");
    }
    let cancel = CancellationToken::default();
    let (sdk, engine) = benchmark_sdk();
    let bytes = match mode.as_str() {
        "compile" | "profile" => compile_artifact(&sdk, source(group, helpers, report), &cancel),
        _ => fs::read(args.next().expect("AWFY artifact")).unwrap(),
    };
    if mode == "compile" {
        fs::write(args.next().unwrap(), bytes).unwrap();
        return;
    }
    let backend = match mode.as_str() {
        "jit" => Backend::Jit,
        "aot" => Backend::Aot,
        "vm" | "profile" | "count" => Backend::Interpreter,
        _ => panic!("unknown AWFY engine"),
    };
    let deployment;
    let linked;
    let program = if matches!(backend, Backend::Aot) {
        let Some(bundle) = aot::prepare(&engine, &bytes, report, &cancel) else {
            println!("UNSUPPORTED");
            return;
        };
        deployment = bundle;
        &deployment.program
    } else {
        let engine = if matches!(backend, Backend::Jit) {
            with_jit(engine).expect("JIT backend")
        } else {
            engine
        };
        linked = engine
            .link(verify_artifact(&bytes, &cancel), &cancel)
            .expect("AWFY link");
        &linked
    };
    // Havlak's recursive DFS can visit thousands of nodes before unwinding.
    let limits = Limits {
        frames: 16384,
        bytes: 32 * 1024 * 1024,
        ..Limits::default()
    };
    let mut actor = program.runtime(limits);
    match mode.as_str() {
        "profile" => return profile::run(&name, 1, || run_entry(&mut actor, &cancel)),
        "count" => return profile::count_entry(&mut actor, 1),
        _ => (),
    }
    actor.start_backend_observation();
    assert_eq!(run_entry(&mut actor, &cancel), 1, "AWFY Kagari oracle");
    let counts = actor.take_backend_observation().unwrap();
    let case = Case {
        report,
        batch: 1,
        expected: 1,
    };
    let supported = case.observe(backend, counts);
    drop(actor);
    if !supported || samples == 0 {
        println!("OK");
        return;
    }
    let mut actor = program.runtime(limits);
    measure(warmups, samples, || run_entry(&mut actor, &cancel));
}
