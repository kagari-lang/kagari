//! Share SDK setup across independent cases, never actors or timed samples.
use std::{fs, hint::black_box, path::Path, time::Instant};

use kagari::engine::with_jit;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{Engine, Program, RuntimeLimits};
use kagari_source::source::SourceFile;
use mlua::{Function, Lua, Result as LuaResult, Table};

use crate::{
    artifact::{benchmark_sdk, compile_artifact, run_entry, verify_artifact},
    comparison::{Backend, Case, Report, aot},
    profile,
};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

struct Input<'a> {
    report: Report<'a>,
    passes: usize,
    group: &'static str,
    helpers: &'static str,
}

impl<'a> Input<'a> {
    fn new(name: &'a str, scale: &str, passes: usize) -> Self {
        let row = include_str!("../suites/awfy/cases.csv")
            .lines()
            .skip(1)
            .find(|line| line.split(',').next() == Some(name))
            .expect("unknown AWFY case");
        let [_, _, group, full, check, dev, bench, helpers]: [&str; 8] =
            row.split(',').collect::<Vec<_>>().try_into().unwrap();
        let size = match scale {
            "full" => full,
            "check" => check,
            "dev" => dev,
            "bench" => bench,
            _ => panic!("unknown AWFY scale"),
        }
        .parse()
        .unwrap();
        assert!(size > 0);
        assert_eq!(
            passes > 0,
            name == "havlak" && matches!(scale, "dev" | "bench")
        );
        Self {
            report: Report { name, size },
            passes,
            group,
            helpers,
        }
    }

    fn source(&self) -> SourceFile {
        let suite = Path::new(ROOT).join("suites/awfy");
        let mut text = String::new();
        for helper in self.helpers.split_whitespace() {
            text.push_str(&fs::read_to_string(suite.join(format!("som/{helper}.kgr"))).unwrap());
            text.push('\n');
        }
        let Report { name, size } = self.report;
        text.push_str(
            &fs::read_to_string(suite.join(self.group).join(format!("{name}.kgr"))).unwrap(),
        );
        let entry = if self.passes == 0 {
            format!("run({size})")
        } else {
            format!("run_passes({size}, {})", self.passes)
        };
        text.push_str(&format!("\nfn main() -> i32 {{ {entry} }}\n"));
        SourceFile::new(format!("{name}.kgr"), text)
    }
}

struct Sampling {
    overflow_checks: bool,
    warmups: usize,
    samples: usize,
    batch_ms: u128,
    probe: bool,
}

impl Sampling {
    fn measure(&self, mut invoke: impl FnMut() -> i32) {
        let mut batch = 1;
        for i in 0..self.warmups {
            let start = Instant::now();
            assert_eq!(black_box(invoke()), 1);
            if i + 1 == self.warmups && self.batch_ms > 0 {
                let ns = start.elapsed().as_nanos().max(1);
                batch = (self.batch_ms * 1_000_000).div_ceil(ns).clamp(1, 1024);
            }
        }
        println!("BATCH,{batch}");
        for index in 0..self.samples {
            let start = Instant::now();
            for _ in 0..batch {
                assert_eq!(black_box(invoke()), 1, "AWFY oracle");
            }
            println!("SAMPLE,{index},{},1", start.elapsed().as_nanos());
        }
        println!("OK");
    }

    fn lua(&self, input: &Input<'_>) -> LuaResult<()> {
        let lua = Lua::new();
        let package = lua.globals().get::<Table>("package")?;
        package.set(
            "path",
            format!("{ROOT}/upstream/awfy/lua/?.lua").replace('\\', "/"),
        )?;
        package.set("cpath", "")?;
        let Report { name, size } = input.report;
        let module = if input.passes == 0 {
            lua.globals()
                .get::<Function>("require")?
                .call::<Table>(name)?
        } else {
            // The pinned Lua module hides LoopTesterApp and counts from zero inclusively.
            // Adjust only that argument in memory; the upstream verifier stays intact.
            let source = fs::read_to_string(Path::new(ROOT).join("upstream/awfy/lua/havlak.lua"))?;
            let call = "main(inner_iterations, 50, 10, 10, 5)";
            assert_eq!(source.matches(call).count(), 1);
            let adjusted = format!("main(inner_iterations, {}, 10, 10, 5)", input.passes - 1);
            lua.load(source.replace(call, &adjusted)).eval::<Table>()?
        };
        let factory = lua
            .load("local b, n = ...; return function() return b:inner_benchmark_loop(n) end")
            .into_function()?;
        let run = factory.call::<Function>((module, size))?;
        if self.samples == 0 {
            assert!(run.call::<bool>(())?, "AWFY Lua oracle");
            println!("OK");
        } else {
            self.measure(|| i32::from(run.call::<bool>(()).unwrap()));
        }
        Ok(())
    }

    fn execute(
        &self,
        program: &Program,
        report: Report<'_>,
        mode: &str,
        cancel: &CancellationToken,
    ) {
        assert_eq!(
            program.overflow_policy().is_checked(),
            self.overflow_checks,
            "AWFY artifact and requested integer policy differ"
        );
        let backend = match mode {
            "jit" | "profile-jit" => Backend::Jit,
            "aot" => Backend::Aot,
            "vm" | "profile" | "count" => Backend::Interpreter,
            _ => panic!("unknown AWFY engine"),
        };
        // Havlak's recursive DFS can visit thousands of nodes before unwinding.
        let limits = RuntimeLimits {
            frames: 16384,
            bytes: 32 * 1024 * 1024,
            ..RuntimeLimits::default()
        };
        let mut actor = program.runtime(limits);
        if mode == "count" {
            return profile::count_entry(&mut actor, 1);
        }
        if self.probe || !matches!(backend, Backend::Interpreter) {
            actor.start_backend_observation();
            assert_eq!(run_entry(&mut actor, cancel), 1, "AWFY Kagari oracle");
            let counts = actor.take_backend_observation().unwrap();
            let case = Case {
                report,
                batch: 1,
                expected: 1,
            };
            if !case.observe(backend, counts) || (self.samples == 0 && mode != "profile-jit") {
                println!("OK");
                return;
            }
            drop(actor);
            actor = program.runtime(limits);
        }
        if matches!(mode, "profile" | "profile-jit") {
            return profile::run(report.name, 1, || run_entry(&mut actor, cancel));
        }
        assert!(self.samples > 0);
        self.measure(|| run_entry(&mut actor, cancel));
    }

    fn linked(
        &self,
        engine: &Engine,
        bytes: &[u8],
        report: Report<'_>,
        mode: &str,
        cancel: &CancellationToken,
    ) {
        if mode == "aot" {
            if let Some(bundle) = aot::prepare(engine, bytes, report, cancel) {
                self.execute(&bundle.program, report, mode, cancel);
            } else {
                println!("UNSUPPORTED");
            }
        } else {
            let program = engine
                .link(verify_artifact(bytes, cancel), cancel)
                .expect("AWFY link");
            self.execute(&program, report, mode, cancel);
        }
    }
}

pub(super) fn run(overflow_checks: bool, mut args: impl Iterator<Item = String>) {
    let mode = args.next().expect("AWFY mode");
    #[cfg(feature = "jit-dump")]
    assert!(
        matches!(mode.as_str(), "jit" | "profile-jit"),
        "diagnostic builds require a checked JIT invocation"
    );
    let cancel = CancellationToken::default();
    if matches!(mode.as_str(), "profile" | "profile-jit") {
        let name = args.next().unwrap();
        let input = Input::new(&name, "full", 0);
        let (sdk, engine) = benchmark_sdk();
        let engine = if mode == "profile-jit" {
            with_jit(engine).expect("JIT backend")
        } else {
            engine
        };
        let bytes = compile_artifact(&sdk, input.source(), overflow_checks, &cancel);
        let sampling = Sampling {
            overflow_checks,
            warmups: 0,
            samples: 0,
            batch_ms: 0,
            probe: false,
        };
        return sampling.linked(&engine, &bytes, input.report, &mode, &cancel);
    }
    let scale = args.next().expect("AWFY scale");
    let sampling = Sampling {
        overflow_checks,
        warmups: args.next().unwrap().parse().unwrap(),
        samples: args.next().unwrap().parse().unwrap(),
        batch_ms: args.next().unwrap().parse().unwrap(),
        probe: args.next().unwrap().parse().unwrap(),
    };
    #[cfg(feature = "jit-dump")]
    assert!(
        sampling.warmups == 0 && sampling.samples == 1 && sampling.batch_ms == 0,
        "diagnostic builds require one sample without warmup or batching"
    );
    let sdk = (mode != "lua").then(|| {
        let (source, engine) = benchmark_sdk();
        let engine = if mode == "jit" {
            with_jit(engine).expect("JIT backend")
        } else {
            engine
        };
        (source, engine)
    });
    while let Some(name) = args.next() {
        let input = Input::new(&name, &scale, args.next().unwrap().parse().unwrap());
        println!("CASE,{name},{}", input.report.size);
        let Some((source, engine)) = &sdk else {
            sampling.lua(&input).expect("AWFY Lua");
            continue;
        };
        let path = args.next().expect("AWFY artifact");
        if mode == "compile" {
            fs::write(
                path,
                compile_artifact(source, input.source(), overflow_checks, &cancel),
            )
            .unwrap();
        } else {
            let bytes = fs::read(path).unwrap();
            sampling.linked(engine, &bytes, input.report, &mode, &cancel);
        }
    }
}
