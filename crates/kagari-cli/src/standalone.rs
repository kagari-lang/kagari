//! Explicit compilation requests shared by kgc and the kg build FILE shortcut.
mod cache;
mod dep_info;

use self::cache::Cache;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    slice,
};

use clap::{Parser, ValueEnum};
use kagari::{
    engine::source::{
        SourceSession,
        driver::Driver,
        standalone::{SourceMode, Standalone},
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::ArtifactKind;
use kagari_stdlib::selection::Selection;

use crate::{
    CliError,
    args::{OutputOptions, ScriptBuild, file_path},
    contracts::Contracts,
    embedding_error,
    progress::{Request, Unit},
    publication::Staged,
    report::{MessageFormat, Report, product::Product},
};

#[derive(Parser)]
#[command(
    name = "kgc",
    about = "Compile one explicit root without workspace or lockfile discovery"
)]
struct Compiler {
    /// Follow declared modules within the directory containing this root.
    #[arg(value_name = "FILE.kgr", value_parser = file_path())]
    source: PathBuf,

    /// Treat only this file as the input, like kg build FILE.
    #[arg(long)]
    single_file: bool,

    /// Logical root name. Defaults to the stem, except for unnamed single files.
    #[arg(long)]
    name: Option<String>,

    /// Select a package or a self-contained application.
    #[arg(long, default_value = "pkg", value_name = "pkg|app", value_parser = kind)]
    kind: ArtifactKind,

    /// Select all, none, or comma-separated Std groups. Core and Alloc remain.
    #[arg(long = "std", default_value = "all", value_name = "all|none|LIST", value_parser = groups)]
    providers: Selection,

    #[command(flatten)]
    contracts: Contracts,

    /// Select the output files. Defaults to kbc for pkg and kapp for app.
    #[arg(long, value_enum, value_delimiter = ',')]
    emit: Vec<Emit>,

    /// Write a single output to this file.
    #[arg(short, long, conflicts_with = "out_dir", value_parser = file_path())]
    output: Option<PathBuf>,

    /// Create outputs in this directory. Defaults to the source directory.
    #[arg(long)]
    out_dir: Option<PathBuf>,

    /// Reuse exact standalone products under DIR/kagari/standalone.
    #[arg(long, value_name = "DIR", conflicts_with = "no_incremental")]
    incremental: Option<PathBuf>,

    /// Bypass standalone caching (the default).
    #[arg(long)]
    no_incremental: bool,

    /// Omit optional source text. Single-file builds already omit it.
    #[arg(long)]
    strip_debug: bool,

    #[command(flatten)]
    script: ScriptBuild,

    #[command(flatten)]
    diagnostics: OutputOptions,
}

fn kind(name: &str) -> Result<ArtifactKind, &'static str> {
    match name {
        "pkg" => Ok(ArtifactKind::Package),
        "app" => Ok(ArtifactKind::Application),
        _ => Err("expected pkg or app"),
    }
}

fn groups(value: &str) -> Result<Selection, String> {
    match value {
        "all" => Ok(Selection::all()),
        "none" => Ok(Selection::default()),
        list => list
            .split(',')
            .map(|name| {
                Selection::all()
                    .iter()
                    .find(|group| group.name() == name)
                    .ok_or_else(|| format!("unknown Std group {name:?}"))
            })
            .collect(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
enum Emit {
    Kbc,
    Kapp,
    Mir,
    DepInfo,
}

impl Emit {
    fn extension(self) -> &'static str {
        match self {
            Self::Kbc => "kbc",
            Self::Kapp => "kapp",
            Self::Mir => "mir",
            Self::DepInfo => "d",
        }
    }
}

pub(super) fn compiler() -> (Result<(), CliError>, OutputOptions) {
    let request = Compiler::try_parse_from(env::args_os()).unwrap_or_else(|error| error.exit());
    request
        .diagnostics
        .validate()
        .unwrap_or_else(|error| error.exit());
    (request.run(), request.diagnostics)
}

pub(super) fn single_file(
    source: PathBuf,
    output: PathBuf,
    kind: ArtifactKind,
    script: ScriptBuild,
    diagnostics: OutputOptions,
) -> Result<(), CliError> {
    Compiler {
        source,
        kind,
        single_file: true,
        name: None,
        providers: Selection::all(),
        contracts: Contracts::default(),
        emit: Vec::new(),
        output: Some(output),
        out_dir: None,
        strip_debug: true,
        incremental: None,
        no_incremental: true,
        script,
        diagnostics,
    }
    .run()
}

impl Compiler {
    fn outputs(&self) -> Result<BTreeMap<Emit, PathBuf>, CliError> {
        if !self.contracts.is_empty() && self.kind == ArtifactKind::Application {
            return Err(CliError::message(
                2,
                "--host-contract requires --kind pkg. Load the package in a configured embedding host.",
            ));
        }
        if self.source.extension() != Some(OsStr::new("kgr")) {
            return Err(CliError::message(2, "expected a .kgr source file"));
        }
        let binary = match self.kind {
            ArtifactKind::Package => Emit::Kbc,
            ArtifactKind::Application => Emit::Kapp,
        };
        let requested = if self.emit.is_empty() {
            slice::from_ref(&binary)
        } else {
            &self.emit
        };
        if self.output.is_some() && requested.len() != 1 {
            return Err(CliError::message(2, "-o requires exactly one output"));
        }
        let stem = self
            .name
            .as_deref()
            .map(OsStr::new)
            .or_else(|| self.source.file_stem())
            .ok_or_else(|| CliError::message(2, "missing root name"))?;
        if !matches!(Path::new(stem).file_name(), Some(name) if name == stem) {
            return Err(CliError::message(2, "expected a simple root name"));
        }
        let dir = self
            .out_dir
            .as_deref()
            .unwrap_or_else(|| self.source.parent().unwrap_or(Path::new(".")));
        let mut paths = BTreeMap::new();
        for &output in requested {
            if matches!(output, Emit::Kbc | Emit::Kapp) && output != binary {
                let kind = if binary == Emit::Kbc { "pkg" } else { "app" };
                return Err(CliError::message(
                    2,
                    format!("--emit {} conflicts with --kind {kind}", output.extension()),
                ));
            }
            let path = self.output.clone().unwrap_or_else(|| {
                let mut filename = stem.to_owned();
                filename.push(".");
                filename.push(output.extension());
                dir.join(filename)
            });
            if path.extension() != Some(OsStr::new(output.extension())) {
                return Err(CliError::message(
                    2,
                    format!("expected a .{} output path", output.extension()),
                ));
            }
            if paths.insert(output, path).is_some() {
                return Err(CliError::message(2, "duplicate output in --emit"));
            }
        }
        Ok(paths)
    }

    fn run(&self) -> Result<(), CliError> {
        let paths = self.outputs()?;
        let request = Request::new("Building", self.diagnostics);
        let context = self
            .name
            .clone()
            .unwrap_or_else(|| self.source.display().to_string());
        request.plan(1);
        let unit = request.unit(0, &context);
        let mut report = Report::new("build");
        let result = self.compile(&unit, &paths, &request.cancel);
        let reused = result.as_ref().is_ok_and(|(_, hit)| *hit);
        let result = result.and_then(|(products, _)| {
            self.publish(&paths, products, &request.cancel, &context, &mut report)
        });
        if reused {
            unit.fresh();
        } else {
            unit.finish(result.is_ok());
        }
        let diagnostic_context =
            if self.name.is_some() || self.diagnostics.message_format == MessageFormat::Json {
                context.as_str()
            } else {
                ""
            };
        report.built(diagnostic_context, result);
        report.complete(&request)
    }

    fn compile(
        &self,
        unit: &Unit<'_>,
        paths: &BTreeMap<Emit, PathBuf>,
        cancel: &CancellationToken,
    ) -> Result<(BTreeMap<Emit, Vec<u8>>, bool), CliError> {
        let mode = if self.single_file {
            SourceMode::SingleFile
        } else {
            SourceMode::ModuleTree
        };
        let mut session = SourceSession::with_std_modules(None, self.providers.iter(), cancel)
            .map_err(embedding_error)?;
        let contracts = self
            .contracts
            .bind(&mut session, Path::new("."), None, cancel)?;
        let driver = unit.capture_driver();
        let capture = driver
            .capture_standalone(&session, &self.source, mode, self.name.as_deref(), cancel)
            .map_err(embedding_error)?;
        let cache = if let Some(dir) = &self.incremental {
            let fingerprint = capture.fingerprint(cancel).map_err(embedding_error)?;
            Some(Cache::open(dir, self, &fingerprint, paths, cancel)?)
        } else {
            None
        };
        let dep_info = if paths.contains_key(&Emit::DepInfo) {
            let targets = paths.values().cloned().collect::<Vec<_>>();
            let inputs = capture.inputs().iter().chain(&contracts);
            Some(dep_info::render(&targets, inputs, cancel)?)
        } else {
            None
        };
        let cached = cache
            .as_ref()
            .map(|cache| cache.load(cancel))
            .transpose()?
            .flatten();
        let reused = cached.is_some();
        let mut products = if let Some(products) = cached {
            products
        } else {
            let driver = unit.driver();
            let checked = capture.compile(cancel).map_err(embedding_error)?;
            let products = self.encode(driver, &checked, paths, cancel)?;
            if let Some(cache) = cache {
                cache.publish(&products, cancel)?;
            }
            products
        };
        if let Some(bytes) = dep_info {
            products.insert(Emit::DepInfo, bytes);
        }
        Ok((products, reused))
    }

    fn encode(
        &self,
        driver: Driver<'_>,
        capture: &Standalone,
        paths: &BTreeMap<Emit, PathBuf>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<Emit, Vec<u8>>, CliError> {
        let mut products = BTreeMap::new();
        if paths.keys().any(|output| *output != Emit::DepInfo) {
            let options = self.script.options(cancel);
            let lowered = driver
                .lower(&capture.checked, &options.lowering)
                .map_err(embedding_error)?;
            if paths.contains_key(&Emit::Mir) {
                products.insert(
                    Emit::Mir,
                    lowered.render_mir().map_err(embedding_error)?.into_bytes(),
                );
            }
            if paths.contains_key(&Emit::Kbc) || paths.contains_key(&Emit::Kapp) {
                let artifact = lowered
                    .into_artifact(!self.single_file && !self.strip_debug)
                    .map_err(embedding_error)?;
                let (output, bytes) = match self.kind {
                    ArtifactKind::Package => (Emit::Kbc, artifact.to_bytes(cancel)),
                    ArtifactKind::Application => {
                        (Emit::Kapp, artifact.to_application_bytes(cancel))
                    }
                };
                let bytes = bytes.map_err(|error| {
                    if cancel.check().is_err() {
                        embedding_error(EmbeddingError::Cancelled)
                    } else {
                        CliError::message(1, error.to_string())
                    }
                })?;
                products.insert(output, bytes);
            }
        }

        Ok(products)
    }

    // Complete checking and staging before the first file replacement.
    fn publish(
        &self,
        paths: &BTreeMap<Emit, PathBuf>,
        products: BTreeMap<Emit, Vec<u8>>,
        cancel: &CancellationToken,
        context: &str,
        report: &mut Report,
    ) -> Result<(), CliError> {
        cancel
            .check()
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        if let Some(directory) = &self.out_dir {
            fs::create_dir_all(directory).map_err(|error| {
                CliError::message(1, format!("cannot create {}: {error}", directory.display()))
            })?;
        }
        let mut prepared = Vec::new();
        for (output, bytes) in products {
            let path = &paths[&output];
            prepared.push((output, path, Staged::write(path, &bytes)?));
        }
        cancel
            .check()
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        for (output, path, staged) in prepared {
            staged.replace(path)?;
            let kind = match output {
                Emit::DepInfo => "dep-info",
                _ => output.extension(),
            };
            report
                .products
                .push(Product::standalone(context, kind, path));
        }
        Ok(())
    }
}
