//! CLI argument declarations and conversion into executable commands.

#[cfg(test)]
mod tests;

use crate::{
    contracts::Contracts,
    report::{Color, MessageFormat, terminal::Progress},
    standalone::Compiler,
};
use clap::{
    ArgMatches, Args, CommandFactory, Error, FromArgMatches, Parser, Subcommand, ValueEnum,
    builder::{NonEmptyStringValueParser, PathBufValueParser, TypedValueParser},
    error::{ContextKind, ContextValue, ErrorKind},
};
use kagari::engine::source::{ArtifactOptions, driver::Profile};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::ArtifactKind;
use kagari_format::{IndentStyle, Newline};
use kagari_lint::{
    policy::{Level, Policy},
    registry::LintId,
};
#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
use std::net::SocketAddr;
use std::{
    ffi::{OsStr, OsString},
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JitMode {
    Off,
    Eager,
    Tiered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cli {
    pub command: Command,
    pub jit: JitMode,
    pub output: OutputOptions,
}

#[derive(Args, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[group(id = "diagnostics", multiple = true)]
#[command(next_help_heading = "Diagnostic output")]
pub(crate) struct OutputOptions {
    /// Select the diagnostic format. Check, lint, test, build and compile support newline-delimited JSON.
    #[arg(long, value_enum, default_value = "human", value_name = "FORMAT")]
    pub message_format: MessageFormat,

    /// Control color in human and short diagnostics.
    #[arg(long, value_enum, default_value = "auto", value_name = "WHEN")]
    pub color: Color,

    /// Control live progress on interactive stderr for human output.
    #[arg(long, value_enum, default_value = "auto", value_name = "WHEN")]
    pub progress: Progress,

    /// Maximum errors to display across all roots (default 30, zero for all).
    #[arg(long, value_name = "N")]
    pub error_limit: Option<usize>,

    /// Suppress routine status output while keeping diagnostics and machine records.
    #[arg(short, long)]
    pub quiet: bool,
}

impl OutputOptions {
    fn validate(self) -> Result<Self, Error> {
        if self.message_format == MessageFormat::Json && self.error_limit.is_some() {
            return Err(Error::raw(
                ErrorKind::ArgumentConflict,
                "--error-limit cannot be used with --message-format json, which reports all collected diagnostics",
            ));
        }
        Ok(self)
    }

    fn text_only(self, command: &str) -> Result<Self, Error> {
        if self.message_format == MessageFormat::Json {
            return Err(Error::raw(
                ErrorKind::InvalidValue,
                format!("{command} accepts only human or short for --message-format"),
            ));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Create {
        destination: Destination,
        options: CreateArgs,
    },
    Lint {
        source: PathBuf,
        policy: Policy,
    },
    LintProject {
        project: ProjectArgs,
        policy: Policy,
    },
    ListRules,
    Explain {
        query: String,
    },
    FormatProject {
        project: ProjectArgs,
        options: FormatArgs,
    },
    Format {
        source: PathBuf,
        options: FormatArgs,
    },
    BuildAot {
        jobs: NonZeroUsize,
        backend: AotProducer,
        source: PathBuf,
        script: ScriptBuild,
        output: PathBuf,
    },
    RunAot {
        bundle: PathBuf,
    },
    SyntaxOnly {
        source: PathBuf,
    },
    Check {
        source: PathBuf,
    },
    CheckProject {
        project: ProjectArgs,
    },
    Test {
        project: ProjectArgs,
        filter: Option<String>,
        list: bool,
    },
    Clean {
        project: ProjectArgs,
        release: bool,
    },
    Compile(Compiler),
    Watch(ProjectArgs),
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    Dap,
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    Debug {
        path: PathBuf,
        listen: SocketAddr,
    },
    RunSource {
        source: PathBuf,
        script: ScriptBuild,
    },
    RunArtifact {
        artifact: PathBuf,
        dependencies: Vec<PathBuf>,
    },
    Inspect {
        artifact: PathBuf,
        dependencies: Vec<PathBuf>,
        mode: DisassemblyMode,
    },
    Project {
        action: ProjectAction,
        options: ProjectArgs,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum DisassemblyMode {
    #[default]
    All,
    ListFunctions,
    Function(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectAction {
    Build(ArtifactKind),
    Run,
}

impl ProjectAction {
    pub fn kind(self) -> ArtifactKind {
        match self {
            Self::Build(kind) => kind,
            Self::Run => ArtifactKind::Package,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProjectArgs {
    pub tests: bool,
    pub contracts: Contracts,
    pub manifest: Option<PathBuf>,
    pub input_root: Option<PathBuf>,
    pub packages: Vec<String>,
    pub workspace: bool,
    pub locked: bool,
    pub offline: bool,
    pub output: Option<PathBuf>,
    pub verify_export: bool,
    pub target_dir: Option<PathBuf>,
    pub incremental: Option<bool>,
    pub jobs: Option<NonZeroUsize>,
    pub script: ScriptBuild,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FormatArgs {
    #[command(flatten)]
    pub status: StatusArgs,

    /// Report formatting differences without writing.
    #[arg(long)]
    pub check: bool,

    /// Set the indentation width (1–16).
    #[arg(long, value_name = "N")]
    pub indent_width: Option<usize>,

    /// Indent with spaces or tabs.
    #[arg(long, value_parser = indent_style)]
    pub indent_style: Option<IndentStyle>,

    /// Set the target line width (20–1000).
    #[arg(long, value_name = "N")]
    pub max_width: Option<usize>,

    /// Set the line ending policy: preserve, lf, or crlf.
    #[arg(long, value_parser = newline)]
    pub newline: Option<Newline>,
}

const TOP_HELP: &str = "\
{usage-heading} {usage}

Core:
  new      Create an application or library in a new directory
  init     Initialize an existing directory, keeping its sources
  run      Run a project, source file, package or application
  build    Compile to a .kbc package or a .kapp application
  compile  Compile an explicit root without project discovery
  check    Check source without building or running it
  test     Run or list project tests
  clean    Remove managed project build outputs

Code Quality:
  fmt      Format source files
  lint     Report source diagnostics
  explain  Explain a compiler diagnostic or lint rule

Inspection:
  inspect  Validate and disassemble a bytecode artifact offline

{options}

Use `kg help <COMMAND>` or `kg <COMMAND> --help` for command options.
";

#[derive(Parser)]
#[command(name = "kg", bin_name = "kg", arg_required_else_help = true, help_template = TOP_HELP)]
struct Arguments {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Create a runnable application or a library in a new directory.
    #[command(
        after_help = "Run `kg new hello`, then `cd hello` and `kg run`. Use `kg new rules --lib` for a library. Both join the nearest workspace unless excluded or created with --standalone."
    )]
    New {
        /// Directory to create.
        path: PathBuf,

        #[command(flatten)]
        options: CreateArgs,
    },
    /// Initialize an existing directory, preserving existing sources and .gitignore.
    #[command(
        after_help = "Reuses src/main.kgr, main.kgr, src/lib.kgr or lib.kgr in that order. With --lib only library roots are considered."
    )]
    Init {
        /// Package directory (defaults to the current directory).
        #[arg(default_value = ".")]
        path: PathBuf,

        #[command(flatten)]
        options: CreateArgs,
    },
    /// Run a project, source file, bytecode package or application.
    Run(RunArgs),
    /// Serve one DAP launch over stdio for a file under the current directory.
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    Dap,
    /// Wait for a local debugger to attach and configure execution.
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    Debug {
        /// A .kgr source, .kbc package or .kapp application.
        #[arg(value_parser = file_path())]
        path: PathBuf,
        /// Loopback address. Port zero picks a free port and reports it on stderr.
        #[arg(long, default_value = "127.0.0.1:0", value_name = "IP:PORT")]
        listen: SocketAddr,
    },
    /// Compile to a linkable bytecode package or a runnable application.
    Build(BuildArgs),
    /// Compile one explicit root without workspace or lockfile discovery.
    Compile {
        #[command(flatten)]
        compiler: Compiler,
        #[command(flatten)]
        diagnostics: OutputOptions,
    },
    /// Check source without building or running it.
    Check(CheckArgs),
    /// Check the selected packages and run matching tests serially.
    #[command(
        after_help = "Use `kg test --list` to check and list tests without running them. A filter must match at least one test across the selected packages."
    )]
    Test(TestArgs),
    /// Remove managed project build outputs.
    #[command(
        after_help = "By default, clean all workspace members in both dev and release. Use -p NAME to select members. Cleanup preserves copies exported with -o."
    )]
    Clean {
        /// Select the parent of the kagari directory used by kg build (default <workspace>/target).
        #[arg(long, value_name = "DIR")]
        target_dir: Option<PathBuf>,

        /// Clean only the release profile.
        #[arg(long)]
        release: bool,

        #[command(flatten)]
        status: StatusArgs,

        #[command(flatten)]
        selection: Selection,
    },
    /// Format source files.
    Fmt(FmtArgs),
    /// Check required language rules and report optional lint findings.
    Lint(LintArgs),
    /// Explain a compiler diagnostic or lint rule without loading a project.
    Explain {
        /// Compiler code (E0204), exact slug (argument-type-mismatch) or lint name (unused_binding).
        #[arg(value_name = "CODE_OR_NAME", value_parser = NonEmptyStringValueParser::new())]
        query: String,
    },
    /// Verify and disassemble bytecode without executing it.
    Inspect(InspectArgs),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Destination {
    New(PathBuf),
    Existing(PathBuf),
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub(crate) struct CreateArgs {
    #[command(flatten)]
    pub status: StatusArgs,

    /// Keep the package independent instead of joining the nearest workspace.
    #[arg(long)]
    pub standalone: bool,

    /// Override the package name inferred from the directory.
    #[arg(long)]
    pub name: Option<String>,

    /// Create a library (src/lib.kgr) instead of an application (src/main.kgr).
    #[arg(long)]
    pub lib: bool,
}

#[derive(Args, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct StatusArgs {
    /// Hide routine messages and keep errors.
    #[arg(short, long)]
    quiet: bool,

    /// Control terminal colors.
    #[arg(long, value_enum, default_value = "auto", value_name = "WHEN")]
    color: Color,
}

impl StatusArgs {
    pub fn output(self) -> OutputOptions {
        OutputOptions {
            quiet: self.quiet,
            color: self.color,
            ..Default::default()
        }
    }
}

#[derive(Args)]
#[group(id = "selection", multiple = true)]
#[command(next_help_heading = "Project selection")]
struct Selection {
    /// Select a project manifest instead of discovering the nearest one.
    #[arg(long = "manifest-path", value_name = "Kagari.toml")]
    manifest: Option<PathBuf>,

    /// Narrow the allowed project input boundary.
    #[arg(long, value_name = "DIRECTORY")]
    input_root: Option<PathBuf>,

    /// Select a package (repeatable).
    #[arg(short = 'p', long = "package", value_name = "NAME", value_parser = NonEmptyStringValueParser::new())]
    packages: Vec<String>,

    /// Select all workspace members.
    #[arg(long, conflicts_with = "packages")]
    workspace: bool,
}

impl Selection {
    fn project(self, resolution: Resolution) -> ProjectArgs {
        ProjectArgs {
            manifest: self.manifest,
            input_root: self.input_root,
            packages: self.packages,
            workspace: self.workspace,
            locked: resolution.locked || resolution.frozen,
            offline: resolution.offline || resolution.frozen,
            ..Default::default()
        }
    }
}

#[derive(Args, Default)]
#[group(id = "resolution", multiple = true)]
#[command(next_help_heading = "Project resolution")]
struct Resolution {
    /// Require an existing, unchanged lockfile.
    #[arg(long)]
    locked: bool,

    /// Prohibit network acquisition.
    #[arg(long)]
    offline: bool,

    /// Apply both --locked and --offline.
    #[arg(long)]
    frozen: bool,
}

#[derive(Args, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[command(next_help_heading = "Source compilation")]
pub(crate) struct ScriptBuild {
    /// Build a release script. Ordinary integer +, -, * and negation wrap by default.
    #[arg(long, conflicts_with = "profile")]
    release: bool,

    /// Select source defaults independently of optimization.
    #[arg(long, value_name = "dev|release", value_parser = profile)]
    profile: Option<Profile>,

    /// Override ordinary integer overflow checks for either profile.
    #[arg(long, value_name = "on|off", value_parser = overflow_checks)]
    pub overflow_checks: Option<bool>,
}

impl ScriptBuild {
    pub(crate) fn profile_name(self) -> &'static str {
        match self.profile() {
            Profile::Dev => "dev",
            Profile::Release => "release",
        }
    }

    pub(crate) fn profile(self) -> Profile {
        self.profile.unwrap_or(if self.release {
            Profile::Release
        } else {
            Profile::Dev
        })
    }

    pub(crate) fn options(self, cancel: &CancellationToken) -> ArtifactOptions {
        ArtifactOptions::for_profile(self.profile(), self.overflow_checks, cancel)
    }
}

fn profile(value: &str) -> Result<Profile, &'static str> {
    match value {
        "dev" => Ok(Profile::Dev),
        "release" => Ok(Profile::Release),
        _ => Err("profile must be dev or release"),
    }
}

fn overflow_checks(value: &str) -> Result<bool, &'static str> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err("overflow checks must be on or off"),
    }
}

#[derive(Args)]
#[command(
    after_help = "Without a target, run the selected project's main entry. Define a non-generic fn main() in the root module. A direct i32 return sets the process exit status. An outer Result::Err exits 1. Other returns exit 0. Bytecode runs without source. Use the dependency files reported for this root by the same build, e.g. kg run server.kbc --dep combat.kbc --dep rules.kbc. A .kapp already includes its application packages."
)]
struct RunArgs {
    /// A .kgr source, .kbc package, .kapp application or trusted --aot directory.
    #[arg(conflicts_with_all = ["selection", "resolution"], value_parser = file_path())]
    target: Option<PathBuf>,

    /// Supply a .kbc dependency of a package (repeatable).
    #[arg(long = "dep", value_name = "PACKAGE.kbc", requires = "target", conflicts_with = "aot", value_parser = file_path())]
    dependencies: Vec<PathBuf>,

    /// Load and execute a trusted native bundle directory (Cargo feature: aot).
    #[arg(long, requires = "target", conflicts_with = "jit")]
    aot: bool,

    /// Choose execution mode. Eager requires a native entry. Tiered starts
    /// in the interpreter. Both compiling modes need the jit feature.
    #[arg(
        long,
        value_enum,
        require_equals = true,
        default_value = "off",
        value_name = "MODE"
    )]
    jit: JitMode,

    /// Maximum concurrent project workers (defaults to available CPUs).
    #[arg(short = 'j', long, value_name = "N", conflicts_with = "target")]
    jobs: Option<NonZeroUsize>,

    #[command(flatten)]
    cache: ProjectCache,

    #[command(flatten)]
    script: ScriptBuild,

    #[command(flatten)]
    selection: Selection,

    #[command(flatten)]
    resolution: Resolution,

    #[command(flatten)]
    diagnostics: OutputOptions,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
pub(crate) enum AotProducer {
    Cranelift,
    Llvm,
}

#[derive(Args)]
#[command(
    after_help = "A standalone build defaults to <stem>.kbc next to the source or <stem>.kapp with --app. Project outputs default to <workspace>/target/kagari/<profile>. Use the immutable paths reported together for each root. Pass each dependency to run or inspect with --dep PATH. Repeat -p NAME for multiple application roots."
)]
struct BuildArgs {
    /// Watch one project package and publish a base and ordered binary patches.
    #[arg(long, conflicts_with_all = ["target", "app", "aot", "incremental", "no_incremental"])]
    watch: bool,

    /// A standalone .kgr source file. Omit to build the selected project.
    #[arg(value_name = "FILE.kgr", conflicts_with_all = ["selection", "resolution", "contracts"], value_parser = file_path())]
    target: Option<PathBuf>,

    /// Pack each selected root with main and its dependencies into a separate .kapp.
    #[arg(long, conflicts_with_all = ["aot", "contracts"])]
    app: bool,

    /// Reopen and verify fresh .kbc or .kapp outputs before publication.
    #[arg(long, conflicts_with_all = ["watch", "aot"])]
    verify_export: bool,

    /// Build a Windows x64 native bundle (Cargo feature: aot).
    /// Cranelift supports reload. LLVM 22.1.8 produces a static installation.
    /// KAGARI_AOT_LINKER selects the linker.
    #[arg(long, value_enum, num_args = 0..=1, require_equals = true, default_missing_value = "cranelift", requires_all = ["target", "output"])]
    aot: Option<AotProducer>,

    /// Set an output file. With --aot supply a directory, with --watch a new directory.
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,

    /// Maximum concurrent compiler workers (projects default to available CPUs, --aot to one).
    #[arg(short = 'j', long, value_name = "N")]
    jobs: Option<NonZeroUsize>,

    #[command(flatten)]
    cache: ProjectCache,

    #[command(flatten)]
    contracts: Contracts,

    #[command(flatten)]
    script: ScriptBuild,

    #[command(flatten)]
    selection: Selection,

    #[command(flatten)]
    resolution: Resolution,

    #[command(flatten)]
    diagnostics: OutputOptions,
}

#[derive(Args)]
struct ProjectCache {
    /// Reuse compiler work after project edits (default in dev). Both profiles reuse unchanged builds.
    #[arg(long, conflicts_with_all = ["no_incremental", "target"])]
    incremental: bool,

    /// Recompile even if a matching generation exists.
    #[arg(long, conflicts_with = "target")]
    no_incremental: bool,

    /// Store project outputs under DIR/kagari/<profile>.
    #[arg(long, value_name = "DIR", conflicts_with = "target")]
    target_dir: Option<PathBuf>,
}

impl ProjectCache {
    fn incremental(&self) -> Option<bool> {
        (self.incremental || self.no_incremental).then_some(self.incremental)
    }
}

#[derive(Args)]
struct CheckArgs {
    /// Check both the ordinary and test variants of each selected root.
    #[arg(long, conflicts_with = "target")]
    tests: bool,

    /// A standalone .kgr source file. Omit to check the selected project.
    #[arg(value_name = "FILE.kgr", conflicts_with_all = ["selection", "resolution", "contracts"], value_parser = file_path())]
    target: Option<PathBuf>,

    /// Maximum concurrent project workers (defaults to available CPUs).
    #[arg(short = 'j', long, value_name = "N", conflicts_with = "target")]
    jobs: Option<NonZeroUsize>,

    /// Reuse checked project bodies from the trusted local store.
    #[arg(long, conflicts_with_all = ["target", "no_incremental"])]
    incremental: bool,

    /// Bypass local project hints (default).
    #[arg(long, conflicts_with = "target")]
    no_incremental: bool,

    /// Use DIR/kagari/dev for project hints.
    #[arg(long, value_name = "DIR", conflicts_with = "target")]
    target_dir: Option<PathBuf>,

    /// Parse one file without resolving imports or checking types.
    #[arg(long, requires = "target")]
    syntax_only: bool,

    #[command(flatten)]
    contracts: Contracts,

    #[command(flatten)]
    diagnostics: OutputOptions,

    #[command(flatten)]
    selection: Selection,

    #[command(flatten)]
    resolution: Resolution,
}

#[derive(Args)]
struct TestArgs {
    /// Case-sensitive substring of the package-qualified test name.
    #[arg(value_name = "FILTER", value_parser = NonEmptyStringValueParser::new())]
    filter: Option<String>,

    /// List matching checked names without compiling executable code.
    #[arg(long)]
    list: bool,

    /// Maximum concurrent compilation workers (defaults to available CPUs).
    #[arg(short = 'j', long, value_name = "N")]
    jobs: Option<NonZeroUsize>,

    #[command(flatten)]
    diagnostics: OutputOptions,

    #[command(flatten)]
    selection: Selection,

    #[command(flatten)]
    resolution: Resolution,
}

#[derive(Args)]
struct FmtArgs {
    /// One source file or '-' for stdin. Omit for the nearest project.
    /// For a directory use --manifest-path <project>/Kagari.toml.
    #[arg(value_name = "FILE.kgr", conflicts_with = "selection")]
    target: Option<PathBuf>,

    /// Read stdin and write the formatted text to stdout.
    #[arg(long, conflicts_with_all = ["target", "selection", "check"])]
    stdin: bool,

    #[command(flatten)]
    format: FormatArgs,

    #[command(flatten)]
    selection: Selection,
}

#[derive(Args)]
struct LintArgs {
    /// Check and lint both the ordinary and test variants of each selected root.
    #[arg(long, conflicts_with_all = ["target", "list_rules"])]
    tests: bool,

    /// A standalone source file. Omit to lint the selected project.
    #[arg(value_name = "FILE.kgr", conflicts_with_all = ["selection", "resolution", "contracts"], value_parser = file_path())]
    target: Option<PathBuf>,

    /// List available lint rules. Use `kg explain <RULE>` for details.
    #[arg(long, conflicts_with_all = ["target", "selection", "resolution", "contracts", "diagnostics", "allow", "warn", "deny"])]
    list_rules: bool,

    #[command(flatten)]
    contracts: Contracts,

    /// Allow a rule (repeatable).
    #[arg(short = 'A', value_name = "RULE", value_parser = lint_id)]
    allow: Vec<LintId>,

    /// Warn on a rule (repeatable).
    #[arg(short = 'W', value_name = "RULE", value_parser = lint_id)]
    warn: Vec<LintId>,

    /// Deny a rule or use 'warnings' to deny all warnings (repeatable).
    #[arg(short = 'D', value_name = "RULE", value_parser = deny_lint)]
    deny: Vec<DenyLint>,

    #[command(flatten)]
    diagnostics: OutputOptions,

    #[command(flatten)]
    selection: Selection,

    #[command(flatten)]
    resolution: Resolution,
}

#[derive(Args)]
#[command(
    after_help = "Inspect a root package with all dependency files reported for that root by the same build. A .kapp needs no dependency files. Even a single function selection verifies the complete graph."
)]
struct InspectArgs {
    /// A .kbc package or .kapp application.
    #[arg(value_name = "ARTIFACT", value_parser = file_path())]
    artifact: PathBuf,

    /// Supply a .kbc dependency for complete package verification (repeatable).
    #[arg(long = "dep", value_name = "PACKAGE.kbc", value_parser = file_path())]
    dependencies: Vec<PathBuf>,

    /// List function headers without disassembling their bodies.
    #[arg(long, conflicts_with = "function")]
    list_functions: bool,

    /// Select an exact qualified name or artifact-local slot, such as '@3'.
    #[arg(long, value_name = "NAME", value_parser = NonEmptyStringValueParser::new())]
    function: Option<String>,
}

#[derive(Clone)]
enum DenyLint {
    Rule(LintId),
    Warnings,
}

impl Cli {
    pub(crate) fn parse<T: Into<OsString> + Clone>(
        args: impl IntoIterator<Item = T>,
    ) -> Result<Self, Error> {
        let matches = Arguments::command()
            .try_get_matches_from(args)
            .map_err(argument_error)?;
        let options = Arguments::from_arg_matches(&matches)?;
        let (output, command) = match options.command {
            Operation::New { path, options } => (
                options.status.output(),
                Command::Create {
                    destination: Destination::New(path),
                    options,
                },
            ),
            Operation::Init { path, options } => (
                options.status.output(),
                Command::Create {
                    destination: Destination::Existing(path),
                    options,
                },
            ),
            Operation::Run(args) => return args.into_cli(),
            #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
            Operation::Dap => (OutputOptions::default(), Command::Dap),
            #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
            Operation::Debug { path, listen } => {
                if !listen.ip().is_loopback() {
                    return Err(Error::raw(
                        ErrorKind::InvalidValue,
                        "--listen requires a loopback address",
                    ));
                }
                (OutputOptions::default(), Command::Debug { path, listen })
            }
            Operation::Build(args) => (args.diagnostics, args.into_command()?),
            Operation::Compile {
                compiler,
                diagnostics,
            } => (diagnostics, Command::Compile(compiler)),
            Operation::Check(args) => (args.diagnostics, args.into_command()?),
            Operation::Test(args) => (
                args.diagnostics,
                Command::Test {
                    project: ProjectArgs {
                        jobs: args.jobs,
                        ..args.selection.project(args.resolution)
                    },
                    filter: args.filter,
                    list: args.list,
                },
            ),
            Operation::Clean {
                status,
                selection,
                release,
                target_dir,
            } => {
                let project = ProjectArgs {
                    workspace: selection.packages.is_empty(),
                    target_dir,
                    ..selection.project(Resolution::default())
                };
                (status.output(), Command::Clean { project, release })
            }
            Operation::Fmt(args) => (args.format.status.output(), args.into_command()?),
            Operation::Lint(args) => {
                let lint = matches
                    .subcommand_matches("lint")
                    .expect("parsed lint command");
                (args.diagnostics, args.into_command(lint))
            }
            Operation::Explain { query } => (OutputOptions::default(), Command::Explain { query }),
            Operation::Inspect(args) => (OutputOptions::default(), args.into_command()),
        };
        Ok(Self {
            command,
            jit: JitMode::Off,
            output: output.validate()?,
        })
    }
}

impl RunArgs {
    fn into_cli(self) -> Result<Cli, Error> {
        let output = self.diagnostics.text_only("kg run")?;
        let command = if self.aot {
            Command::RunAot {
                bundle: self.target.expect("--aot requires a target"),
            }
        } else if let Some(source) = self.target {
            match source.extension().and_then(OsStr::to_str) {
                Some("kgr") if self.dependencies.is_empty() => Command::RunSource {
                    source,
                    script: self.script,
                },
                Some("kgr") => {
                    return Err(Error::raw(
                        ErrorKind::InvalidValue,
                        "--dep requires a .kbc package target",
                    ));
                }
                Some("kbc" | "kapp") => Command::RunArtifact {
                    artifact: source,
                    dependencies: self.dependencies,
                },
                _ => {
                    return Err(Error::raw(
                        ErrorKind::InvalidValue,
                        "run expects a .kgr source, .kbc package or .kapp application file; use `kg run --aot <BUNDLE_DIR>` for a trusted native bundle",
                    ));
                }
            }
        } else {
            Command::Project {
                action: ProjectAction::Run,
                options: ProjectArgs {
                    jobs: self.jobs,
                    incremental: self.cache.incremental(),
                    target_dir: self.cache.target_dir,
                    script: self.script,
                    ..self.selection.project(self.resolution)
                },
            }
        };
        if matches!(
            command,
            Command::RunAot { .. } | Command::RunArtifact { .. }
        ) && self.script != ScriptBuild::default()
        {
            return Err(Error::raw(
                ErrorKind::ArgumentConflict,
                "--profile, --release and --overflow-checks require source or a project. Artifacts use their build settings.",
            ));
        }
        Ok(Cli {
            command,
            jit: self.jit,
            output,
        })
    }
}

impl BuildArgs {
    fn into_command(self) -> Result<Command, Error> {
        if self.watch {
            self.diagnostics.text_only("kg build --watch")?;
            if self.output.is_none()
                && (self.diagnostics.quiet
                    || self.diagnostics.message_format == MessageFormat::Short)
            {
                return Err(Error::raw(
                    ErrorKind::MissingRequiredArgument,
                    "--watch requires --output when status messages are suppressed",
                ));
            }
            if self.output.is_some() && self.cache.target_dir.is_some() {
                return Err(Error::raw(
                    ErrorKind::ArgumentConflict,
                    "--watch uses either --output or --target-dir",
                ));
            }
            return Ok(Command::Watch(ProjectArgs {
                contracts: self.contracts,
                output: self.output,
                jobs: self.jobs,
                target_dir: self.cache.target_dir,
                script: self.script,
                ..self.selection.project(self.resolution)
            }));
        }
        let kind = if self.app {
            ArtifactKind::Application
        } else {
            ArtifactKind::Package
        };
        if self.aot.is_none()
            && let Some(path) = &self.output
            && path.extension() != Some(OsStr::new(kind.extension()))
        {
            return Err(Error::raw(
                ErrorKind::InvalidValue,
                format!("this build requires a .{} output path", kind.extension()),
            ));
        }
        let Some(source) = self.target else {
            return Ok(Command::Project {
                action: ProjectAction::Build(kind),
                options: ProjectArgs {
                    contracts: self.contracts,
                    output: self.output,
                    verify_export: self.verify_export,
                    jobs: self.jobs,
                    incremental: self.cache.incremental(),
                    target_dir: self.cache.target_dir,
                    script: self.script,
                    ..self.selection.project(self.resolution)
                },
            });
        };
        require_source(&source, "build")?;
        if let Some(backend) = self.aot {
            Ok(Command::BuildAot {
                jobs: self.jobs.unwrap_or(NonZeroUsize::MIN),
                backend,
                script: self.script,
                source,
                output: self.output.expect("--aot requires an output directory"),
            })
        } else {
            if self.jobs.is_some() {
                return Err(Error::raw(
                    ErrorKind::ArgumentConflict,
                    "--jobs requires a project or --aot",
                ));
            }
            Ok(Command::Compile(Compiler::single_file(
                source,
                self.output,
                kind,
                self.verify_export,
                self.script,
            )))
        }
    }
}

impl CheckArgs {
    fn into_command(self) -> Result<Command, Error> {
        let Some(source) = self.target else {
            return Ok(Command::CheckProject {
                project: ProjectArgs {
                    tests: self.tests,
                    jobs: self.jobs,
                    incremental: (self.incremental || self.no_incremental)
                        .then_some(self.incremental),
                    target_dir: self.target_dir,
                    contracts: self.contracts,
                    ..self.selection.project(self.resolution)
                },
            });
        };
        require_source(&source, "check")?;
        if self.syntax_only {
            Ok(Command::SyntaxOnly { source })
        } else {
            Ok(Command::Check { source })
        }
    }
}

impl FmtArgs {
    fn into_command(self) -> Result<Command, Error> {
        let options = self.format;
        let target = self.target.or_else(|| self.stdin.then(|| "-".into()));
        if let Some(source) = target {
            if source.as_os_str() == "-" && options.check {
                return Err(Error::raw(
                    ErrorKind::ArgumentConflict,
                    "fmt cannot use --check with stdin",
                ));
            }
            Ok(Command::Format { source, options })
        } else {
            Ok(Command::FormatProject {
                project: self.selection.project(Resolution::default()),
                options,
            })
        }
    }
}

impl LintArgs {
    fn into_command(self, matches: &ArgMatches) -> Command {
        if self.list_rules {
            return Command::ListRules;
        }
        let mut policy = Policy::default();
        let mut overrides = Vec::new();
        // A later flag for the same rule wins, even across -A, -W and -D.
        for (name, rules, level) in [
            ("allow", self.allow, Level::Allow),
            ("warn", self.warn, Level::Warn),
        ] {
            let entries = rules.into_iter().map(|rule| (rule, level));
            overrides.extend(matches.indices_of(name).into_iter().flatten().zip(entries));
        }
        for (index, deny) in matches
            .indices_of("deny")
            .into_iter()
            .flatten()
            .zip(self.deny)
        {
            match deny {
                DenyLint::Warnings => policy.deny_warnings = true,
                DenyLint::Rule(rule) => overrides.push((index, (rule, Level::Deny))),
            }
        }
        overrides.sort_unstable_by_key(|(index, _)| *index);
        policy
            .overrides
            .extend(overrides.into_iter().map(|(_, entry)| entry));

        if let Some(source) = self.target {
            Command::Lint { source, policy }
        } else {
            Command::LintProject {
                project: ProjectArgs {
                    tests: self.tests,
                    contracts: self.contracts,
                    ..self.selection.project(self.resolution)
                },
                policy,
            }
        }
    }
}

impl InspectArgs {
    fn into_command(self) -> Command {
        let mode = if self.list_functions {
            DisassemblyMode::ListFunctions
        } else {
            self.function
                .map_or(DisassemblyMode::All, DisassemblyMode::Function)
        };
        Command::Inspect {
            artifact: self.artifact,
            dependencies: self.dependencies,
            mode,
        }
    }
}

fn require_source(path: &Path, command: &str) -> Result<(), Error> {
    if path.extension().is_some_and(|ext| ext == "kgr") {
        Ok(())
    } else {
        Err(Error::raw(
            ErrorKind::InvalidValue,
            format!("{command} expects a .kgr source file; see `kg {command} --help`"),
        ))
    }
}

pub(crate) fn file_path() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.as_os_str() == "-" {
            Err("stdin is supported only by fmt")
        } else {
            Ok(path)
        }
    })
}

fn lint_id(name: &str) -> Result<LintId, String> {
    LintId::parse(name).ok_or_else(|| format!("unknown lint rule `{}`", name.escape_default()))
}

fn deny_lint(name: &str) -> Result<DenyLint, String> {
    if name == "warnings" {
        Ok(DenyLint::Warnings)
    } else {
        lint_id(name).map(DenyLint::Rule)
    }
}

fn indent_style(value: &str) -> Result<IndentStyle, &'static str> {
    match value {
        "spaces" => Ok(IndentStyle::Spaces),
        "tabs" => Ok(IndentStyle::Tabs),
        _ => Err("indent style must be spaces or tabs"),
    }
}

fn newline(value: &str) -> Result<Newline, &'static str> {
    match value {
        "preserve" => Ok(Newline::Preserve),
        "lf" => Ok(Newline::Lf),
        "crlf" => Ok(Newline::Crlf),
        _ => Err("newline must be preserve, lf, or crlf"),
    }
}

fn argument_error(error: Error) -> Error {
    if error.kind() == ErrorKind::InvalidSubcommand
        && let Some(ContextValue::String(name)) = error.get(ContextKind::InvalidSubcommand)
    {
        return Error::raw(
            error.kind(),
            format!(
                "unknown subcommand `{}`; use `kg run <FILE>` to execute a file or `kg --help` for usage",
                name.escape_default()
            ),
        );
    }
    // Clap can echo a rejected token in both the error and its suggestions.
    for context in [ContextKind::InvalidArg, ContextKind::InvalidValue] {
        if let Some(ContextValue::String(token)) = error.get(context) {
            let escaped = token.escape_debug().to_string();
            if escaped != *token {
                return Error::raw(
                    error.kind(),
                    format!("invalid argument or value `{escaped}`; see `kg --help`"),
                );
            }
        }
    }
    error
}
