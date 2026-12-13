//! Matched Lua/Kagari execution with setup separated and every checksum verified.
mod comparison;
mod cost_breakdown;
#[cfg(feature = "diagnostics")]
mod diagnostics;
mod execution_controls;
mod forms;
mod micro_ops;
mod numeric;
mod profile;
mod workloads;

use std::{env, hint::black_box, path::PathBuf, time::Instant};

use kagari::engine::source::{self, SourceSession};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_runtime::compact::{Engine, Runtime};
use kagari_source::source::SourceFile;
use kagari_stdlib::io;

use comparison::{Case, Comparison, Entry, Report};
use mlua::{Function, Lua};
use workloads::{WORKLOADS, Workload};

enum MicroKbc {
    Emit(PathBuf),
    Load(PathBuf),
}

struct Options {
    samples: usize,
    warmups: usize,
    reverse: bool,
    interpreter_only: bool,
    aot: bool,
    profile: Option<String>,
    workload: Option<String>,
    numeric_matrix: bool,
    source_forms: bool,
    cost_breakdown: bool,
    micro_ops: bool,
    micro_counts: Option<PathBuf>,
    only: Option<String>,
    kagari_only: bool,
    kbc: Option<MicroKbc>,
    shared_generic_migration: bool,
    fixture_evidence: bool,
    diagnostics: bool,
    execution_controls: bool,
}

impl Options {
    fn parse() -> Self {
        let mut options = Self {
            samples: 11,
            warmups: 3,
            reverse: false,
            interpreter_only: false,
            aot: false,
            profile: None,
            workload: None,
            numeric_matrix: false,
            source_forms: false,
            cost_breakdown: false,
            micro_ops: false,
            micro_counts: None,
            only: None,
            kagari_only: false,
            kbc: None,
            shared_generic_migration: false,
            fixture_evidence: false,
            diagnostics: false,
            execution_controls: false,
        };
        for argument in env::args().skip(1) {
            match argument.as_str() {
                "--check" => {
                    options.samples = 1;
                    options.warmups = 0;
                }
                "--reverse" => options.reverse = true,
                "--interpreter-only" => options.interpreter_only = true,
                "--aot" => options.aot = true,
                "--numeric-matrix" => options.numeric_matrix = true,
                "--source-forms" => options.source_forms = true,
                "--micro-ops" => options.micro_ops = true,
                "--kagari-only" => options.kagari_only = true,
                _ if argument.starts_with("--only=") => {
                    assert!(options.only.is_none(), "specify --only once");
                    options.only = Some(argument["--only=".len()..].to_owned());
                }
                _ if argument.starts_with("--emit-kbc=") || argument.starts_with("--load-kbc=") => {
                    assert!(
                        options.kbc.is_none(),
                        "specify --emit-kbc or --load-kbc only once, not both"
                    );
                    let (flag, directory) = argument.split_once('=').unwrap();
                    assert!(!directory.is_empty(), "{flag} requires a directory");
                    options.kbc = Some(if flag == "--emit-kbc" {
                        MicroKbc::Emit(directory.into())
                    } else {
                        MicroKbc::Load(directory.into())
                    });
                }
                _ if argument.starts_with("--micro-counts=") => {
                    options.micro_counts = Some(argument["--micro-counts=".len()..].into());
                }
                "--cost-breakdown" => {
                    options.cost_breakdown = true;
                    options.interpreter_only = true;
                }
                "--shared-generic-migration=fixed" => {
                    options.shared_generic_migration = true;
                }
                "--fixture-evidence" => options.fixture_evidence = true,
                "--execution-controls" => options.execution_controls = true,
                "--diagnostics" => {
                    #[cfg(not(feature = "diagnostics"))]
                    panic!("build with --features diagnostics");
                    #[cfg(feature = "diagnostics")]
                    {
                        options.diagnostics = true;
                        options.interpreter_only = true;
                    }
                }
                _ if argument.starts_with("--profile=") => {
                    options.profile = Some(argument["--profile=".len()..].to_owned());
                }
                _ if argument.starts_with("--workload=") => {
                    options.workload = Some(argument["--workload=".len()..].to_owned());
                }
                _ => panic!(
                    "unknown argument: {argument}; supported: --check, --reverse, --interpreter-only, --aot, --numeric-matrix, --source-forms, --cost-breakdown, --micro-ops, --only=CASE[,CASE...], --kagari-only, --emit-kbc=DIR, --load-kbc=DIR, --micro-counts=DIR, --shared-generic-migration=fixed, --fixture-evidence, --execution-controls, --diagnostics, --profile=WORKLOAD, --workload=WORKLOAD"
                ),
            }
        }
        assert!(
            !cfg!(feature = "diagnostics") || options.diagnostics,
            "diagnostic builds cannot measure throughput; use --diagnostics"
        );
        assert!(
            !options.diagnostics || !options.numeric_matrix,
            "numeric diagnostics are unsupported"
        );
        assert!(
            !options.execution_controls
                || (!options.source_forms
                    && !options.numeric_matrix
                    && options.workload.is_none()
                    && options.profile.is_none()),
            "execution controls require a separate run"
        );
        assert!(
            options.workload.is_none()
                || (!options.numeric_matrix && !options.source_forms && options.profile.is_none()),
            "--workload selects the original suite and cannot be combined with a matrix or profile"
        );
        assert!(
            !options.shared_generic_migration
                || (!options.source_forms
                    && !options.numeric_matrix
                    && !options.execution_controls
                    && !options.diagnostics
                    && options.workload.is_none()
                    && options.profile.is_none()),
            "shared generic migration requires a separate timing run"
        );
        assert!(
            !options.cost_breakdown
                || (!options.numeric_matrix
                    && !options.source_forms
                    && !options.shared_generic_migration
                    && !options.execution_controls
                    && !options.diagnostics
                    && options.workload.is_none()),
            "cost breakdown requires a separate run"
        );
        assert!(
            !options.micro_ops
                || (!options.numeric_matrix
                    && !options.source_forms
                    && !options.cost_breakdown
                    && !options.shared_generic_migration
                    && !options.execution_controls
                    && !options.diagnostics
                    && options.workload.is_none()),
            "micro ops requires a separate run"
        );
        if options.only.is_some() || options.kagari_only || options.kbc.is_some() {
            assert!(
                options.micro_ops
                    && options.interpreter_only
                    && !options.aot
                    && options.profile.is_none()
                    && options.micro_counts.is_none(),
                "--only, --kagari-only, --emit-kbc and --load-kbc require --micro-ops --interpreter-only without --aot, --profile or --micro-counts"
            );
        }
        assert!(
            options.micro_ops || options.micro_counts.is_none(),
            "--micro-counts requires --micro-ops"
        );
        assert!(
            options.micro_counts.is_none() || options.profile.is_none(),
            "--micro-counts cannot be combined with --profile"
        );
        assert!(
            !options.fixture_evidence
                || options.source_forms
                || options.cost_breakdown
                || options.micro_ops
                || options.shared_generic_migration,
            "fixture evidence is available for source forms, cost breakdown, micro ops, and migration"
        );
        assert!(
            !options.aot || options.compare_native(),
            "--aot requires an ordinary original, source forms, or micro ops run without --interpreter-only"
        );
        options
    }

    fn compare_native(&self) -> bool {
        !self.interpreter_only
            && !self.diagnostics
            && self.profile.is_none()
            && self.micro_counts.is_none()
            && !self.numeric_matrix
            && !self.cost_breakdown
            && !self.execution_controls
            && !self.shared_generic_migration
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
        compile_artifact(&source, source_file, &cancel)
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

fn unused_output() -> io::OutputBindings {
    io::bindings(|_, _| panic!("benchmark does not produce script output"))
}

fn benchmark_sdk() -> (SourceSession, Engine) {
    source::standard(unused_output(), None, &CancellationToken::default())
        .expect("checked standard library installation")
}

fn compile_artifact(
    source: &SourceSession,
    file: SourceFile,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let checked = source.compile_source(file).expect("Kagari compilation");
    source::export(&checked, Default::default())
        .expect("Kagari artifact")
        .to_bytes(cancel)
        .expect("Kagari artifact encoding")
}

fn verify_artifact(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (program, _) = CompactArtifact::from_bytes(bytes, cancel)
        .expect("Compact artifact verification")
        .into_parts();
    program
}

fn run_entry(runtime: &mut Runtime, cancel: &CancellationToken) -> i32 {
    runtime
        .run_entry(cancel)
        .expect("Kagari execution")
        .scalar::<i32>()
        .expect("i32 benchmark result")
}

fn main() {
    let options = Options::parse();
    println!("phase,workload,engine,size,batch,sample,ns,checksum");
    if options.micro_ops {
        micro_ops::run(&options);
        return;
    }
    if options.execution_controls {
        execution_controls::run(&options);
        return;
    }
    if options.cost_breakdown {
        cost_breakdown::run(&options);
        return;
    }
    if options.source_forms || options.shared_generic_migration {
        forms::run(&options);
        return;
    }
    if options.numeric_matrix {
        numeric::run(&options);
        return;
    }
    if let Some(name) = &options.profile {
        let workload = WORKLOADS
            .iter()
            .find(|workload| workload.name == name)
            .expect("unknown workload");
        run(workload, &options);
        return;
    }
    if let Some(name) = &options.workload {
        let workload = WORKLOADS
            .iter()
            .find(|workload| workload.name == name)
            .expect("unknown workload");
        run(workload, &options);
        return;
    }
    let mut workloads: Vec<_> = WORKLOADS.iter().collect();
    if options.reverse {
        workloads.reverse();
    }
    for workload in workloads {
        run(workload, &options);
    }
}

#[cfg(test)]
mod tests {
    use super::{Options, WORKLOADS, Workload, run};
    #[test]
    fn matched_scripts_handle_empty_and_single_element_inputs() {
        let options = Options {
            samples: 1,
            warmups: 0,
            reverse: false,
            interpreter_only: true,
            aot: false,
            profile: None,
            workload: None,
            numeric_matrix: false,
            source_forms: false,
            cost_breakdown: false,
            micro_ops: false,
            micro_counts: None,
            only: None,
            kagari_only: false,
            kbc: None,
            shared_generic_migration: false,
            fixture_evidence: false,
            diagnostics: false,
            execution_controls: false,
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
