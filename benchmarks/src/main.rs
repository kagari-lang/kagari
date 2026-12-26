//! Benchmark entrypoint and matched Lua/Kagari execution for the original suite.
mod artifact;
mod awfy;
mod cli;
mod comparison;
mod cost_breakdown;
#[cfg(feature = "diagnostics")]
mod diagnostics;
mod execution_controls;
mod forms;
mod gc;
mod jit_calls;
mod micro_ops;
mod numeric;
mod profile;
mod workloads;

use std::{hint::black_box, thread::Builder, time::Instant};

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::Runtime;
use kagari_source::source::SourceFile;
use mlua::{Function, Lua};

use artifact::{benchmark_sdk, compile_artifact, run_entry, unused_output, verify_artifact};
use cli::{MicroKbc, Options, Suite};
use comparison::{Case, Comparison, Entry, Report};
use workloads::{WORKLOADS, Workload};

fn main() {
    let (overflow_checks, args) = cli::arguments();
    if args.first().is_some_and(|arg| arg == "gc") {
        assert!(overflow_checks, "GC controls use checked arithmetic");
        return gc::run(&args[1..]);
    }
    if args.first().is_some_and(|arg| arg == "jit-calls") {
        return jit_calls::run(overflow_checks, &args[1..]);
    }
    if args.first().is_some_and(|arg| arg == "awfy") {
        // Native Havlak DFS exceeds the default Windows main thread stack.
        Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || awfy::run(overflow_checks, args.into_iter().skip(1)))
            .unwrap()
            .join()
            .unwrap();
        return;
    }
    let options = Options::parse(overflow_checks, args);
    #[cfg(feature = "jit-dump")]
    assert!(
        options.compare_native() && options.samples == 1 && options.warmups == 0 && !options.aot,
        "diagnostic builds require a JIT suite with --check"
    );
    eprintln!(
        "BENCH_OVERFLOW_CHECKS,{}",
        if overflow_checks { "on" } else { "off" }
    );
    println!("phase,workload,engine,size,batch,sample,ns,checksum");
    match options.suite {
        Suite::Original => run_original(&options),
        Suite::SourceForms => forms::run(&options),
        Suite::MicroOps => micro_ops::run(&options),
        Suite::NumericMatrix => numeric::run(&options),
        Suite::CostBreakdown => cost_breakdown::run(&options),
        Suite::ExecutionControls => execution_controls::run(&options),
    }
}

fn run_original(options: &Options) {
    if let Some(name) = options.profile.as_ref().or(options.workload.as_ref()) {
        let workload = WORKLOADS
            .iter()
            .find(|workload| workload.name == name)
            .expect("unknown workload");
        run(workload, options);
        return;
    }
    let mut workloads: Vec<_> = WORKLOADS.iter().collect();
    if options.reverse {
        workloads.reverse();
    }
    for workload in workloads {
        run(workload, options);
    }
}

struct Record<'a> {
    workload: &'a Workload,
    sample: usize,
}

impl Record<'_> {
    fn emit(&self, phase: &str, engine: &str, batch: usize, ns: u128, checksum: i64) {
        println!(
            "{phase},{},{engine},{},{batch},{},{ns},{checksum}",
            self.workload.name, self.workload.size, self.sample,
        );
    }

    fn setup<T>(&self, phase: &str, engine: &str, action: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = action();
        let elapsed = start.elapsed().as_nanos();
        self.emit(phase, engine, 1, elapsed, 0);
        result
    }

    fn execution(&self, engine: &str, expected: i32, mut action: impl FnMut() -> i32) {
        let mut checksum = 0_i64;
        let start = Instant::now();
        for _ in 0..self.workload.batch {
            checksum += i64::from(black_box(action()));
        }
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(
            checksum,
            i64::from(expected) * self.workload.batch as i64,
            "{} {engine}",
            self.workload.name
        );
        self.emit("execute", engine, self.workload.batch, elapsed, checksum);
    }
}

struct ExecutionRoutes {
    runtime: Runtime,
    cancel: CancellationToken,
    lua_entry: Function,
}

impl ExecutionRoutes {
    fn kagari(&mut self) -> i32 {
        run_entry(&mut self.runtime, &self.cancel)
    }

    fn lua(&self) -> i32 {
        self.lua_entry.call::<i32>(()).expect("Lua execution")
    }

    fn measure(&mut self, workload: &Workload, options: &Options) {
        let expected = (workload.reference)(workload.size);
        #[cfg(feature = "diagnostics")]
        if options.diagnostics {
            println!("DIAGNOSTIC_WORKLOAD,{}", workload.name);
            diagnostics::measure(workload.name, expected, || {
                run_entry(&mut self.runtime, &self.cancel)
            });
            return;
        }
        if options.profile.is_some() {
            profile::run(workload.name, expected, || {
                run_entry(&mut self.runtime, &self.cancel)
            });
            profile::count_entry(&mut self.runtime, expected);
            return;
        }
        for _ in 0..options.warmups {
            assert_eq!(
                self.kagari(),
                expected,
                "warmup {} kagari_vm",
                workload.name
            );
            assert_eq!(self.lua(), expected, "warmup {} lua54", workload.name);
        }
        for sample in 0..options.samples {
            let mut engines = ["kagari_vm", "lua54"];
            if (sample % 2 == 1) != options.reverse {
                engines.reverse();
            }
            let record = Record { workload, sample };
            for engine in engines {
                if engine == "lua54" {
                    record.execution(engine, expected, || self.lua());
                } else {
                    record.execution(engine, expected, || self.kagari());
                }
            }
        }
    }
}

fn run(workload: &Workload, options: &Options) {
    let kagari_source = workload.kagari.replace("__N__", &workload.size.to_string());
    let lua_source = workload.lua.replace("__N__", &workload.size.to_string());
    let record = Record {
        workload,
        sample: 0,
    };
    let cancel = CancellationToken::default();
    let (source, engine) = record.setup("engine_init", "kagari_vm", benchmark_sdk);
    let source_file = SourceFile::new(format!("benchmark_{}.kgr", workload.name), kagari_source);
    let artifact = record.setup("source_to_artifact", "kagari_vm", || {
        compile_artifact(&source, source_file, options.overflow_checks, &cancel)
    });
    let verified = record.setup("artifact_prepare", "kagari_vm", || {
        verify_artifact(&artifact, &cancel)
    });
    let program = record.setup("program_link", "kagari_vm", || {
        engine.link(verified, &cancel).expect("program link")
    });
    let mut runtime = record.setup("runtime_init", "kagari_vm", || {
        program.runtime(Default::default())
    });
    let lua = record.setup("engine_init", "lua54", Lua::new);
    assert_eq!(lua.globals().get::<String>("_VERSION").unwrap(), "Lua 5.4");
    let chunk = record.setup("source_to_chunk", "lua54", || {
        lua.load(lua_source.as_str())
            .set_name(workload.name)
            .into_function()
            .expect("Lua compilation")
    });
    let lua_entry = record.setup("module_init", "lua54", || {
        chunk.call::<Function>(()).expect("Lua module setup")
    });
    if options.compare_native() {
        let report = Report {
            name: workload.name,
            size: workload.size,
        };
        let case = Case {
            report,
            batch: workload.batch,
            expected: (workload.reference)(workload.size),
        };
        Comparison::prepare(
            &program,
            engine,
            &artifact,
            report,
            Default::default(),
            &cancel,
            options.aot,
        )
        .measure(options, case, Entry::Main, &mut runtime, || {
            lua_entry.call::<i32>(()).expect("Lua execution")
        });
        return;
    }
    if options.profile.is_some() && !options.diagnostics {
        profile::count_lua(&lua, &lua_entry, (workload.reference)(workload.size));
    }
    ExecutionRoutes {
        runtime,
        cancel,
        lua_entry,
    }
    .measure(workload, options);
}

#[cfg(test)]
mod tests {
    use super::{Options, WORKLOADS, Workload, run};

    #[test]
    fn matched_scripts_handle_empty_and_single_element_inputs() {
        let options = Options {
            samples: 1,
            warmups: 0,
            interpreter_only: true,
            ..Options::default()
        };
        for size in [0, 1] {
            for workload in WORKLOADS {
                let small = Workload {
                    name: workload.name,
                    size,
                    batch: 1,
                    kagari: workload.kagari,
                    lua: workload.lua,
                    reference: workload.reference,
                };
                run(&small, &options);
            }
        }
    }
}
