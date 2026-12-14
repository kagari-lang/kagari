mod aot;
mod args;
mod checking;
mod compact;
mod disassembly;
mod formatting;
mod project;
mod report;
mod tool_config;

use crate::{
    args::{Cli, Command},
    formatting::project as format_project,
};
use kagari::{engine::source::SourceSession, error::EmbeddingError};
use kagari_runtime::compact::HostError;
use kagari_source::{
    presentation::DiagnosticRecord, source::SourceFile, source_database::SourceSnapshot,
};

use kagari_stdlib::io as script_io;

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

fn main() -> ExitCode {
    let cli = Cli::parse(env::args_os()).unwrap_or_else(|error| error.exit());
    match run_cli(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "{error}");
            ExitCode::from(error.exit_code())
        }
    }
}

fn run_cli(cli: Cli) -> Result<(), CliError> {
    match cli.command {
        Command::FormatProject { project, options } => format_project::run(&project, &options),
        Command::Format { source, options } => formatting::run(&source, &options),
        Command::BuildAot {
            source,
            output,
            script,
        } => aot::build(&source, &output, script),
        Command::RunAot { bundle } => {
            require_run_target(&bundle, true)?;
            aot::run(&bundle)
        }
        Command::Project { action, options } => project::run(action, options, cli.jit),
        Command::SyntaxOnly { source, format } => checking::syntax_only(&source, format),
        Command::Check { source, format } => checking::source(&source, format),
        Command::Lint {
            source,
            format,
            policy,
        } => checking::lint_source(&source, format, &policy),
        Command::LintProject { project, policy } => checking::lint_project(
            &project,
            &env::current_dir().map_err(|error| CliError::message(1, error.to_string()))?,
            &policy,
        ),
        Command::ListRules => {
            checking::rule_help(None);
            Ok(())
        }
        Command::Explain { rule } => {
            checking::rule_help(Some(rule));
            Ok(())
        }
        Command::BuildSource {
            source,
            output,
            kind,
            script,
        } => compact::build_source(&source, &output, kind, script),
        Command::RunSource { source, script } => {
            require_run_target(&source, false)?;
            compact::run_source(&source, script, cli.jit)
        }
        Command::RunArtifact {
            artifact,
            dependencies,
        } => {
            require_run_target(&artifact, false)?;
            compact::run_artifact(&artifact, &dependencies, cli.jit)
        }
        Command::Inspect {
            artifact,
            dependencies,
            mode,
        } => disassembly::run(&artifact, &dependencies, &mode),
    }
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

fn write_source_artifact(output: &Path, bytes: &[u8]) -> Result<(), CliError> {
    fs::write(output, bytes).map_err(|error| {
        CliError::message(
            1,
            format!("failed to write artifact `{}`: {error}", output.display()),
        )
    })?;
    println!("built {}", output.display());
    Ok(())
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

fn print_embedding_diagnostics(diagnostics: &[DiagnosticRecord], sources: Option<&SourceSnapshot>) {
    for diagnostic in diagnostics {
        let origin = diagnostic
            .span
            .and_then(|span| {
                sources
                    .filter(|sources| sources.contains(span))?
                    .file(span.file)
            })
            .map(|file| format!("{}: ", file.name()))
            .unwrap_or_default();
        match diagnostic.span {
            Some(span) => eprintln!(
                "{origin}{}: {} at {}..{}",
                diagnostic.code, diagnostic.message, span.range.start, span.range.end
            ),
            None => eprintln!("{}: {}", diagnostic.code, diagnostic.message),
        }
    }
}

fn print_source_error(source: &SourceSession, error: EmbeddingError) -> CliError {
    if let EmbeddingError::Diagnostics { diagnostics } = error {
        print_embedding_diagnostics(&diagnostics, Some(&source.source_snapshot()));
        CliError::message(1, "diagnostics emitted")
    } else {
        print_embedding_error(error)
    }
}

fn print_embedding_error(error: impl Into<EmbeddingError>) -> CliError {
    match error.into() {
        EmbeddingError::Diagnostics { diagnostics } => {
            print_embedding_diagnostics(&diagnostics, None);
            CliError::message(1, "diagnostics emitted")
        }
        other => CliError::message(1, format!("{}: {other:?}", other.code())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
struct CliError {
    code: u8,
    message: String,
}

impl CliError {
    fn message(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn exit_code(&self) -> u8 {
        self.code
    }
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::error::ErrorKind;
    use kagari_bytecode::artifact::ArtifactKind;
    use rstest::rstest;
    use std::iter;

    fn parse(args: &[&str]) -> Cli {
        Cli::parse(iter::once("kg").chain(args.iter().copied())).expect("args should parse")
    }

    #[rstest]
    #[case::build_aot_output(&["build", "--aot", "main.kgr", "-o", "release.aot"], Command::BuildAot {script: Default::default(), source: "main.kgr".into(), output: "release.aot".into()})]
    #[case::run_aot_bundle(&["run", "--aot", "release.aot"], Command::RunAot {bundle: "release.aot".into()})]
    #[case::build_output_before_source(&["build", "-o", "main.kbc", "main.kgr"], Command::BuildSource {script: Default::default(), source: "main.kgr".into(), output: "main.kbc".into(), kind: ArtifactKind::Package})]
    #[case::application(&["build", "--app", "main.kgr"], Command::BuildSource {script: Default::default(), source: "main.kgr".into(), output: "main.kapp".into(), kind: ArtifactKind::Application})]
    fn parses_pipeline_commands(#[case] args: &[&str], #[case] command: Command) {
        assert_eq!(
            parse(args),
            Cli {
                command,
                jit: false
            }
        );
    }

    #[test]
    fn rejects_jit_for_aot_bundle() {
        let error = Cli::parse(["kg", "run", "--aot", "release.aot", "--jit"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ArgumentConflict);
        assert!(error.to_string().contains("--aot"));
        assert!(error.to_string().contains("--jit"));
    }

    #[rstest]
    #[case::source_with_jit(&["run", "--jit", "main.kgr"], Command::RunSource {script: Default::default(), source: "main.kgr".into()}, true)]
    #[case::artifact(&["run", "main.kbc", "--dep", "a.kbc", "--dep", "b.kbc"], Command::RunArtifact {artifact: "main.kbc".into(), dependencies: vec!["a.kbc".into(),"b.kbc".into()]}, false)]
    fn parses_source_artifact_and_jit_run_modes(
        #[case] args: &[&str],
        #[case] command: Command,
        #[case] jit: bool,
    ) {
        assert_eq!(parse(args), Cli { command, jit });
    }
}
