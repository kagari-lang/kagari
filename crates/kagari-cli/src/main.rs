mod aot;
mod args;
mod checking;
mod compact;
mod contracts;
mod create;
#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
mod debugger;
mod delivery;
mod disassembly;
mod explain;
mod formatting;
mod progress;
mod project;
mod report;
mod standalone;
mod testing;
mod tool_config;
mod toolchain;
mod writeback;

use crate::{
    args::{Cli, Command, OutputOptions},
    formatting::project as format_project,
    progress::{Operation, Request},
    project::watch,
    report::Report,
};
use kagari::error::EmbeddingError;
use kagari_base::observe;
use kagari_package::storage;
use kagari_runtime::compact::HostError;
use kagari_source::{presentation::DiagnosticReport, source::SourceFile};
use kagari_stdlib::io as script_io;
use mimalloc::MiMalloc;
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process,
};

// Workers often release allocations from other threads. Keep the allocator
// choice in the CLI so embedded hosts control their own allocator.
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

fn main() {
    // Drop observations and CLI output before handing the script's i32 to the OS.
    let status = {
        let _observation = observe::start();
        let _stage = observe::span("cli.total");
        let cli = Cli::parse(env::args_os()).unwrap_or_else(|error| error.exit());
        let output = cli.output;
        run_cli(cli).unwrap_or_else(|error| i32::from(report_error(error, output)))
    };
    if status != 0 {
        process::exit(status);
    }
}

fn report_error(error: CliError, output: OutputOptions) -> u8 {
    match error {
        CliError::Reported(code) => code,
        CliError::Source(diagnostics) => {
            if let Err(error) = Report::write_source_failure(
                "",
                &diagnostics,
                &Request::new(Operation::Diagnostics, output),
            ) {
                let _ = writeln!(io::stderr().lock(), "failed to write diagnostics: {error}");
            }
            1
        }
        CliError::Message { code, message } => {
            let _ = writeln!(io::stderr().lock(), "{message}");
            code
        }
    }
}

fn run_cli(cli: Cli) -> Result<i32, CliError> {
    compact::require_jit_feature(cli.jit)?;
    match cli.command {
        Command::Create {
            destination,
            options,
        } => create::run(destination, options),
        Command::FormatProject { project, options } => format_project::run(&project, &options),
        Command::Format { source, options } => formatting::run(&source, &options),
        Command::BuildAot {
            jobs,
            backend,
            source,
            output,
            script,
        } => aot::build(&source, &output, backend, script, jobs, cli.output),
        Command::RunAot { bundle } => {
            require_run_target(&bundle, true)?;
            return aot::run(&bundle, cli.output);
        }
        Command::Clean { project, release } => {
            project::clean(&project, release, &current_dir()?, cli.output)
        }
        Command::Project { action, options } => {
            return project::run(action, options, cli.jit, cli.output);
        }
        Command::Watch(project) => {
            return watch::run(&project, &current_dir()?, cli.output);
        }
        Command::SyntaxOnly { source } => {
            let request = Request::new(Operation::Check, cli.output);
            checking::syntax_only(&source, &request).complete(&request)
        }
        Command::Check { source } => {
            let request = Request::new(Operation::Check, cli.output);
            checking::source_report(&source, None, &request).complete(&request)
        }
        Command::Lint { source, policy } => {
            let request = Request::new(Operation::Lint, cli.output);
            checking::source_report(&source, Some(&policy), &request).complete(&request)
        }
        Command::Test {
            project,
            filter,
            list,
        } => testing::run(
            &project,
            &current_dir()?,
            filter.as_deref(),
            list,
            cli.output,
        ),
        Command::CheckProject { project } => {
            let request = Request::new(Operation::Check, cli.output);
            checking::project_report(&project, &current_dir()?, None, &request).complete(&request)
        }
        Command::LintProject { project, policy } => {
            let request = Request::new(Operation::Lint, cli.output);
            checking::project_report(&project, &current_dir()?, Some(&policy), &request)
                .complete(&request)
        }
        Command::ListRules => explain::list_rules(),
        Command::Explain { query } => explain::run(&query),
        Command::Compile(compiler) => compiler.run(cli.output),
        #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
        Command::Dap => debugger::stdio(),
        #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
        Command::Debug { path, listen } => debugger::tcp(&path, listen),
        Command::RunSource { source, script } => {
            require_run_target(&source, false)?;
            return compact::run_source(
                &source,
                script,
                cli.jit,
                &Request::new(Operation::Compile(script), cli.output),
            );
        }
        Command::RunArtifact {
            artifact,
            dependencies,
        } => {
            require_run_target(&artifact, false)?;
            return compact::run_artifact(&artifact, &dependencies, cli.jit, cli.output);
        }
        Command::Inspect {
            artifact,
            dependencies,
            mode,
        } => disassembly::run(&artifact, &dependencies, &mode),
    }?;
    Ok(0)
}

fn require_run_target(path: &Path, directory: bool) -> Result<(), CliError> {
    let metadata = fs::metadata(path).map_err(|error| {
        CliError::message(
            1,
            format!("cannot access run target `{}`: {error}", path.display()),
        )
    })?;
    let expected = if directory && !metadata.is_dir() {
        "`kg run --aot <BUNDLE_DIR>` expects a trusted native bundle directory"
    } else if !directory && !metadata.is_file() {
        "`kg run <FILE>` expects a regular .kgr, .kbc or .kapp file; use `kg run --aot <BUNDLE_DIR>` for a trusted native bundle"
    } else {
        return Ok(());
    };
    Err(CliError::message(2, expected))
}

fn read_source(path: &Path) -> Result<SourceFile, CliError> {
    let text = fs::read_to_string(path).map_err(|error| {
        CliError::message(1, format!("failed to read `{}`: {error}", path.display()))
    })?;
    Ok(SourceFile::new(path.display().to_string(), text))
}

fn output_bindings() -> script_io::OutputBindings {
    script_io::bindings(|text, suffix| {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.write_all(suffix.as_bytes()))
            .and_then(|()| stdout.flush())
            .map_err(|error| HostError::new(error.to_string()))
    })
}

fn current_dir() -> Result<PathBuf, CliError> {
    env::current_dir().map_err(|error| CliError::message(1, error.to_string()))
}

fn embedding_error(error: impl Into<EmbeddingError>) -> CliError {
    let error = error.into();
    if matches!(error, EmbeddingError::InvalidEntry { .. }) {
        return CliError::message(
            1,
            format!("{error}\nhelp: define `fn main() {{ ... }}` in the root module"),
        );
    }
    if let Some(report) = error.diagnostics() {
        CliError::Source(report.clone())
    } else {
        CliError::message(1, format!("{}: {error:?}", error.code()))
    }
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("{message}")]
    Message { code: u8, message: String },

    #[error("source compilation failed")]
    Source(DiagnosticReport),

    #[error("command failed with status {0}")]
    Reported(u8),
}

impl From<storage::Error> for CliError {
    fn from(error: storage::Error) -> Self {
        Self::message(1, error.to_string())
    }
}

impl CliError {
    fn message(code: u8, message: impl Into<String>) -> Self {
        Self::Message {
            code,
            message: message.into(),
        }
    }

    fn exit_code(&self) -> u8 {
        match self {
            Self::Message { code, .. } | Self::Reported(code) => *code,
            Self::Source(_) => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use crate::{
        args::{AotProducer, JitMode},
        standalone::Compiler,
    };
    use clap::error::ErrorKind;
    use kagari_bytecode::artifact::ArtifactKind;
    use rstest::rstest;
    use std::{iter, num::NonZeroUsize};

    fn parse(args: &[&str]) -> Cli {
        Cli::parse(iter::once("kg").chain(args.iter().copied())).expect("args should parse")
    }

    #[rstest]
    #[case::build_aot_output(&["build", "--aot", "-j", "4", "main.kgr", "-o", "release.aot"], Command::BuildAot {jobs: NonZeroUsize::new(4).unwrap(), backend: AotProducer::Cranelift, script: Default::default(), source: "main.kgr".into(), output: "release.aot".into()})]
    #[case::build_llvm_output(&["build", "--aot=llvm", "main.kgr", "-o", "release.aot"], Command::BuildAot {jobs: NonZeroUsize::MIN, backend: AotProducer::Llvm, script: Default::default(), source: "main.kgr".into(), output: "release.aot".into()})]
    #[case::run_aot_bundle(&["run", "--aot", "release.aot"], Command::RunAot {bundle: "release.aot".into()})]
    #[case::build_output_before_source(&["build", "-o", "main.kbc", "main.kgr"], Command::Compile(Compiler::single_file("main.kgr".into(), Some("main.kbc".into()), ArtifactKind::Package, false, Default::default())))]
    #[case::application(&["build", "--app", "main.kgr", "--verify-export"], Command::Compile(Compiler::single_file("main.kgr".into(), None, ArtifactKind::Application, true, Default::default())))]
    fn parses_pipeline_commands(#[case] args: &[&str], #[case] command: Command) {
        assert_eq!(
            parse(args),
            Cli {
                command,
                jit: JitMode::Off,
                output: Default::default(),
            }
        );
    }

    #[test]
    fn rejects_jit_for_aot_bundle() {
        let error = Cli::parse(["kg", "run", "--aot", "release.aot", "--jit=tiered"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ArgumentConflict);
        assert!(error.to_string().contains("--aot"));
        assert!(error.to_string().contains("--jit"));
    }

    #[rstest]
    #[case::source_with_jit(&["run", "--jit=eager", "main.kgr"], Command::RunSource {script: Default::default(), source: "main.kgr".into()}, JitMode::Eager)]
    #[case::artifact(&["run", "main.kbc", "--dep", "a.kbc", "--dep", "b.kbc"], Command::RunArtifact {artifact: "main.kbc".into(), dependencies: vec!["a.kbc".into(),"b.kbc".into()]}, JitMode::Off)]
    fn parses_source_artifact_and_jit_run_modes(
        #[case] args: &[&str],
        #[case] command: Command,
        #[case] jit: JitMode,
    ) {
        assert_eq!(
            parse(args),
            Cli {
                command,
                jit,
                output: Default::default()
            }
        );
    }
}
