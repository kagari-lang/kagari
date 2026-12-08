#[cfg(feature = "jit")]
use kagari::program::native::NativeCompiler;
use kagari_stdlib::{io as script_io, portable};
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
use kagari::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::{
        KagariEngine,
        source::{ArtifactOptions, PreparationOptions, SourceSession},
    },
    error::EmbeddingError,
    program::{Compilation, Program, ProgramPreparationError},
    runtime::{LoadOptions, Runtime},
};
use kagari_bytecode::artifact::ArtifactCompatibility;
#[cfg(feature = "jit")]
use kagari_codegen_cranelift::CraneliftBackend;

use kagari_runtime::execution::ExecutionReport;
use kagari_runtime::{
    error::RuntimeError,
    host::HostError,
    module::{InstalledProgram, entry::ProgramEntry},
    native::installation::NativeInstallation,
};
use kagari_source::{
    presentation::DiagnosticRecord, source::SourceFile, source_database::SourceSnapshot,
};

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
    // Select Compact here only when both official bytecode/map pairs and their
    // readers switch together.
    run_cli_with(cli, None)
}

fn run_cli_with(cli: Cli, images: Option<compact::Images<'_>>) -> Result<(), CliError> {
    match cli.command {
        Command::FormatProject { project, options } => format_project::run(&project, &options),
        Command::Format { source, options } => formatting::run(&source, &options),
        Command::BuildAot { source, output } => aot::build(images, &source, &output),
        Command::RunAot { bundle } => {
            require_run_target(&bundle, true)?;
            aot::run(images, &bundle)
        }
        Command::Project { action, options } => project::run(action, options, cli.jit, images),
        Command::SyntaxOnly { source, format } => checking::syntax_only(&source, format),
        Command::Check { source, format } => checking::source(&source, format, images),
        Command::Lint {
            source,
            format,
            policy,
        } => checking::lint_source(&source, format, &policy, images),
        Command::LintProject { project, policy } => checking::lint_project(
            &project,
            &env::current_dir().map_err(|error| CliError::message(1, error.to_string()))?,
            &policy,
            images,
        ),
        Command::ListRules => {
            checking::rule_help(None);
            Ok(())
        }
        Command::Explain { rule } => {
            checking::rule_help(Some(rule));
            Ok(())
        }
        Command::BuildSource { source, output } => match images {
            Some(images) => compact::build_source(images, &source, &output),
            None => build_source(&source, &output),
        },
        Command::RunSource { source } => {
            require_run_target(&source, false)?;
            match images {
                Some(images) => compact::run_source(images, &source, cli.jit),
                None => run_source(&source, cli.jit),
            }
        }
        Command::RunArtifact { artifact } => {
            if let Some(images) = images {
                require_run_target(&artifact, false)?;
                return compact::run_artifact(images, &artifact, cli.jit);
            }
            if cli.jit {
                return Err(CliError::message(
                    2,
                    "`.kbc` artifacts are bytecode-only until MC03; run without `--jit`, use `kg run --jit <FILE.kgr>`, or use `kg run --aot <BUNDLE_DIR>`",
                ));
            }
            require_run_target(&artifact, false)?;
            run_artifact(&artifact)
        }
        Command::Inspect { artifact, mode } => disassembly::run(&artifact, &mode, images.is_some()),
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
        "`kg run <FILE>` expects a regular .kgr or .kbc file; use `kg run --aot <BUNDLE_DIR>` for a trusted native bundle"
    } else {
        return Ok(());
    };
    Err(CliError::message(2, expected))
}

fn build_source(path: &Path, output: &Path) -> Result<(), CliError> {
    let source = read_source(path)?;
    let engine = cli_engine()?;
    let artifact = engine
        .compile_to_artifact(source, ArtifactOptions::default())
        .map_err(|error| print_source_error(engine.source_session(), error))?;
    let bytes = artifact
        .to_bytes()
        .map_err(|error| CliError::message(1, error.to_string()))?;
    write_source_artifact(output, &bytes)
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

fn source_preparation(jit: bool) -> PreparationOptions {
    let _ = jit;
    PreparationOptions {
        #[cfg(feature = "jit")]
        retain_native_input: jit,
        ..Default::default()
    }
}

fn run_source(path: &Path, jit: bool) -> Result<(), CliError> {
    let source = read_source(path)?;
    let engine = cli_engine()?;
    let program = engine
        .compile(source, source_preparation(jit))
        .map_err(|error| print_source_error(engine.source_session(), error))?;
    run_prepared_program(
        engine.native_installation(),
        &program,
        LoadOptions {
            program_name: Some(path.display().to_string()),
        },
        jit,
    )
}

fn run_artifact(path: &Path) -> Result<(), CliError> {
    let bytes = fs::read(path).map_err(|error| {
        CliError::message(
            1,
            format!("failed to read artifact `{}`: {error}", path.display()),
        )
    })?;
    let artifact = BytecodeArtifact::from_bytes(&bytes)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let program = Program::from_artifact(
        artifact,
        &ArtifactCompatibility::default(),
        &Default::default(),
    )
    .map_err(print_program_error)?;
    let installation = portable::installation(Some(output_bindings()), &Default::default())
        .map_err(print_embedding_error)?;
    run_program(
        &installation,
        RunInput::Interpreter(&program),
        LoadOptions::default(),
    )
}

enum RunInput<'a> {
    Interpreter(&'a Program),
    Jit(&'a Compilation),
}

fn run_prepared_program(
    installation: &NativeInstallation,
    program: &Compilation,
    load_options: LoadOptions,
    jit: bool,
) -> Result<(), CliError> {
    let input = if jit {
        RunInput::Jit(program)
    } else {
        RunInput::Interpreter(program.program())
    };
    run_program(installation, input, load_options)
}

fn run_program(
    installation: &NativeInstallation,
    input: RunInput<'_>,
    load_options: LoadOptions,
) -> Result<(), CliError> {
    let (program, jit_policy) = match input {
        RunInput::Interpreter(program) => (program, JitPolicy::Disabled),
        RunInput::Jit(compilation) => (compilation.program(), JitPolicy::Enabled),
    };
    let context = ExecutionContext {
        jit_policy,
        ..Default::default()
    };
    let mut runtime = installation.runtime(Default::default());
    runtime.set_default_context(context.clone());
    let loaded = runtime
        .load_program(program, load_options)
        .map_err(print_embedding_error)?;

    let report = match input {
        RunInput::Interpreter(_) => runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .map_err(print_embedding_error),
        RunInput::Jit(compilation) => {
            execute_entry_with_jit(&mut runtime, compilation, &loaded, &context)
        }
    }?;
    if let Some(failure) = report.failure {
        return Err(CliError::message(1, format!("Result::Err: {failure}")));
    }
    Ok(())
}

#[cfg(feature = "jit")]
fn execute_entry_with_jit(
    runtime: &mut Runtime,
    program: &Compilation,
    loaded: &InstalledProgram,
    context: &ExecutionContext,
) -> Result<ExecutionReport, CliError> {
    let mut backend = CraneliftBackend::for_host()
        .map_err(|error| CliError::message(1, format!("failed to initialize JIT: {error}")))?;
    let prepared = NativeCompiler::default()
        .prepare(
            program,
            ProgramEntry::Main,
            &mut backend,
            &context.cancellation,
        )
        .and_then(|native_code| native_code.install(runtime, loaded))
        .map_err(|error| CliError::message(1, format!("native preparation failed: {error}")))?;
    runtime
        .execute_prepared(loaded, ProgramEntry::Main, &[], context, &prepared)
        .map_err(print_embedding_error)
}

#[cfg(not(feature = "jit"))]
fn execute_entry_with_jit(
    _runtime: &mut Runtime,
    _program: &Compilation,
    _loaded: &InstalledProgram,
    _context: &ExecutionContext,
) -> Result<ExecutionReport, CliError> {
    Err(CliError::message(
        2,
        "this kagari binary was built without the `jit` feature",
    ))
}

fn read_source(path: &Path) -> Result<SourceFile, CliError> {
    let text = fs::read_to_string(path).map_err(|error| {
        CliError::message(1, format!("failed to read `{}`: {error}", path.display()))
    })?;
    Ok(SourceFile::new(path.display().to_string(), text))
}

fn cli_engine() -> Result<KagariEngine, CliError> {
    let registration = |error: RuntimeError| CliError::message(1, error.to_string());
    let mut engine = KagariEngine::builder().map_err(registration)?;
    engine
        .install_standard_library(Some(output_bindings()), &Default::default())
        .map_err(print_embedding_error)?;
    engine.build().map_err(print_embedding_error)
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

fn print_program_error(error: ProgramPreparationError) -> CliError {
    match error {
        ProgramPreparationError::Artifact(error) => {
            print_embedding_error(EmbeddingError::ArtifactValidation { error })
        }
        ProgramPreparationError::Cancelled => print_embedding_error(EmbeddingError::Cancelled),
        other => CliError::message(1, format!("program preparation failed: {other}")),
    }
}

fn print_embedding_error(error: impl Into<EmbeddingError>) -> CliError {
    match error.into() {
        EmbeddingError::Diagnostics { diagnostics } => {
            print_embedding_diagnostics(&diagnostics, None);
            CliError::message(1, "diagnostics emitted")
        }
        EmbeddingError::Runtime { error } => CliError::message(
            1,
            format!(
                "{}: {error}{}{}",
                error.code(),
                error
                    .task_origin()
                    .map(|origin| format!(
                        "\n  originating task: {:?}, cancellation: {:?}",
                        origin.task, origin.cancellation
                    ))
                    .unwrap_or_default(),
                error.trace().map(ToString::to_string).unwrap_or_default()
            ),
        ),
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
    use super::{Cli, Command, run_cli};
    use crate::{args::DisassemblyMode, disassembly};
    use clap::error::ErrorKind;
    use kagari::BytecodeArtifact;
    use rstest::rstest;
    use std::{
        fs, iter, process,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn parse(args: &[&str]) -> Cli {
        Cli::parse(iter::once("kg").chain(args.iter().copied())).expect("args should parse")
    }

    #[rstest]
    #[case::build_aot_output(&["build", "--aot", "main.kgr", "-o", "release.aot"], Command::BuildAot {source: "main.kgr".into(), output: "release.aot".into()})]
    #[case::run_aot_bundle(&["run", "--aot", "release.aot"], Command::RunAot {bundle: "release.aot".into()})]
    #[case::build_output_before_source(&["build", "-o", "main.kbc", "main.kgr"], Command::BuildSource {source: "main.kgr".into(), output: "main.kbc".into()})]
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
    #[case::source_with_jit(&["run", "--jit", "main.kgr"], Command::RunSource {source: "main.kgr".into()}, true)]
    #[case::artifact(&["run", "main.kbc"], Command::RunArtifact {artifact: "main.kbc".into()}, false)]
    fn parses_source_artifact_and_jit_run_modes(
        #[case] args: &[&str],
        #[case] command: Command,
        #[case] jit: bool,
    ) {
        assert_eq!(parse(args), Cli { command, jit });
    }

    #[test]
    fn disassembly_validates_and_selects_without_source() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time should be valid")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kagari-cli-{unique}-{}", process::id()));
        fs::create_dir_all(&dir).expect("temp dir should be created");
        let source = dir.join("main.kgr");
        let artifact = dir.join("main.kbc");
        fs::write(&source, "fn main() -> i32 { 42 }").expect("source should be written");

        run_cli(Cli {
            command: Command::BuildSource {
                source: source.clone(),
                output: artifact.clone(),
            },

            jit: false,
        })
        .expect("build command should succeed");

        let compiled =
            BytecodeArtifact::from_bytes(&fs::read(&artifact).expect("artifact should exist"))
                .expect("artifact should decode");
        let program = &compiled.program;
        let root = program.root.index();
        let main = program.modules[root]
            .functions
            .iter()
            .position(|function| function.name == "main")
            .expect("root module should contain main");
        let selector = format!("@{root}:{main}");
        let header_prefix = format!("fn {selector} ");

        fs::remove_file(&source).expect("disassembly must not need the source file");
        let mut listing = Vec::new();
        disassembly::run_with_writer(
            &artifact,
            &DisassemblyMode::ListFunctions,
            false,
            &mut listing,
        )
        .expect("directory should succeed without source");
        let listing = String::from_utf8(listing).unwrap();
        assert!(listing.starts_with("artifact: "));
        let header = listing
            .lines()
            .find(|line| line.starts_with(&header_prefix))
            .expect("directory should list main's artifact-local slot");
        let mut full = Vec::new();
        disassembly::run_with_writer(&artifact, &DisassemblyMode::All, false, &mut full)
            .expect("full disassembly should succeed without source");
        let full = String::from_utf8(full).unwrap();
        assert!(full.starts_with("artifact: "));
        assert!(full.contains(header));
        assert_ne!(full, listing, "full output must include the function body");
        let mut selected = Vec::new();
        disassembly::run_with_writer(
            &artifact,
            &DisassemblyMode::Function(selector),
            false,
            &mut selected,
        )
        .expect("slot selection should succeed without source");
        let selected = String::from_utf8(selected).unwrap();
        assert!(selected.starts_with("artifact: "));
        assert_eq!(
            selected
                .lines()
                .filter(|line| line.starts_with("fn @"))
                .collect::<Vec<_>>(),
            [header],
            "selection must include only the requested function",
        );
        assert!(
            selected.contains("return"),
            "selection must include the body"
        );
        let mut rejected = Vec::new();
        let error = disassembly::run_with_writer(
            &artifact,
            &DisassemblyMode::Function("@999:0".into()),
            false,
            &mut rejected,
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert!(rejected.is_empty(), "selection must precede normal output");
        fs::write(&artifact, b"invalid KBC").unwrap();
        let error = disassembly::run_with_writer(
            &artifact,
            &DisassemblyMode::ListFunctions,
            false,
            &mut rejected,
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert!(rejected.is_empty(), "validation must precede normal output");

        fs::remove_dir_all(dir).expect("temp dir should be removed");
    }

    #[test]
    fn returned_errors_report_the_original_site_from_source_and_artifact() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("kagari-cli-origin-{unique}-{}", process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("main.kgr");
        let artifact = dir.join("main.kbc");
        fs::write(&source, "fn fail()->Result<i32,String>{\n    Err(\"original\")\n}\nfn main()->Result<i32,String>{Ok(fail()?)}").unwrap();
        run_cli(Cli {
            command: Command::BuildSource {
                source: source.clone(),
                output: artifact.clone(),
            },

            jit: false,
        })
        .unwrap();
        let direct = run_cli(Cli {
            command: Command::RunSource {
                source: source.clone(),
            },

            jit: false,
        })
        .unwrap_err();
        assert_eq!(direct.exit_code(), 1);
        assert!(direct.to_string().contains("Result::Err: original"));
        assert!(direct.to_string().contains("main.kgr:2:5"));
        // Portable reporting must not read edited source files during artifact execution.
        fs::write(&source, "this is no longer the compiled code").unwrap();
        let encoded = run_cli(Cli {
            command: Command::RunArtifact { artifact },

            jit: false,
        })
        .unwrap_err();
        assert_eq!(direct.to_string(), encoded.to_string());
        fs::remove_file(&source).unwrap();
        fs::remove_file(dir.join("main.kbc")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
