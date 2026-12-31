//! Explicit compilation requests for kg compile and kg build FILE.
mod cache;
mod dep_info;
mod libraries;
mod products;

use self::{
    cache::Cache,
    libraries::Libraries,
    products::{Emit, Products},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use clap::{Args, ValueEnum};
use kagari::engine::source::{
    ArtifactOptions, SourceSession,
    driver::Driver,
    standalone::{LibraryOutput, SourceMode, Standalone},
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_bytecode::artifact::ArtifactKind;
use kagari_stdlib::selection::Selection;

use crate::{
    CliError,
    args::{OutputOptions, ScriptBuild, file_path},
    compact,
    contracts::Contracts,
    delivery::Delivery,
    embedding_error,
    progress::{Operation, Request, Unit, write_error},
    report::{MessageFormat, Report},
};

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Compiler {
    /// Follow declared modules within the directory containing this root.
    #[arg(value_name = "FILE.kgr", value_parser = file_path())]
    source: PathBuf,

    /// Treat only this file as the input, like kg build FILE.
    #[arg(long)]
    single_file: bool,

    /// Logical root name. Defaults to the stem, except for unnamed single files.
    #[arg(long)]
    name: Option<String>,

    /// Select a reusable library unit, package, or self-contained application.
    #[arg(long, value_enum, default_value = "pkg")]
    kind: Kind,

    /// Select all, none, or comma-separated Std groups. Core and Alloc remain.
    #[arg(long = "std", default_value = "all", value_name = "all|none|LIST", value_parser = groups)]
    providers: Selection,

    #[command(flatten)]
    contracts: Contracts,

    #[command(flatten)]
    libraries: Libraries,

    /// Defaults to unit for lib, kbc for pkg and kapp for app.
    /// A unit includes metadata. Metadata alone cannot satisfy --extern.
    #[arg(long, value_enum, value_delimiter = ',')]
    emit: Vec<Emit>,

    /// Write a single output to this file.
    #[arg(short, long, conflicts_with = "out_dir", value_parser = file_path())]
    output: Option<PathBuf>,

    /// Create outputs here. A library unit defaults to <name>.unit under the
    /// source directory. Other outputs default to the source directory.
    #[arg(long)]
    out_dir: Option<PathBuf>,

    /// Reuse verified products under DIR/kagari/standalone.
    /// Metadata or dep-info alone always requires fresh compilation.
    #[arg(long, value_name = "DIR", conflicts_with = "no_incremental")]
    incremental: Option<PathBuf>,

    /// Bypass standalone caching (the default).
    #[arg(long)]
    no_incremental: bool,

    /// Reopen and verify fresh .kbc or .kapp outputs before publication.
    #[arg(long)]
    verify_export: bool,

    /// Omit optional source text. Single-file builds already omit it.
    #[arg(long)]
    strip_debug: bool,

    #[command(flatten)]
    script: ScriptBuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Kind {
    Lib,
    Pkg,
    App,
}

impl Kind {
    fn artifact(self) -> Option<ArtifactKind> {
        match self {
            Self::Lib => None,
            Self::Pkg => Some(ArtifactKind::Package),
            Self::App => Some(ArtifactKind::Application),
        }
    }

    fn primary(self) -> Emit {
        match self {
            Self::Lib => Emit::Unit,
            Self::Pkg => Emit::Kbc,
            Self::App => Emit::Kapp,
        }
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

impl Compiler {
    pub(crate) fn single_file(
        source: PathBuf,
        output: Option<PathBuf>,
        kind: ArtifactKind,
        verify_export: bool,
        script: ScriptBuild,
    ) -> Self {
        Self {
            source,
            kind: match kind {
                ArtifactKind::Package => Kind::Pkg,
                ArtifactKind::Application => Kind::App,
            },
            single_file: true,
            name: None,
            providers: compact::groups(),
            contracts: Contracts::default(),
            libraries: Libraries::default(),
            emit: Vec::new(),
            output,
            out_dir: None,
            verify_export,
            strip_debug: true,
            incremental: None,
            no_incremental: true,
            script,
        }
    }

    pub(crate) fn run(&self, diagnostics: OutputOptions) -> Result<(), CliError> {
        let paths = self.outputs()?;
        let request = Request::new(Operation::Build(self.script), diagnostics);
        let context = self
            .name
            .clone()
            .unwrap_or_else(|| self.source.display().to_string());
        if request.shell.interactive() {
            request
                .shell
                .action("Building", &context)
                .map_err(write_error)?;
        }
        request.plan(1);
        let unit = request.unit(0, &context);
        let mut report = Report::new("build");
        let result = self.compile(&unit, &paths, &request.cancel);
        let reused = result.as_ref().is_ok_and(|products| products.reused);
        let result = result.and_then(|products| {
            products.publish(self, &paths, &request.cancel, &context, &mut report)
        });
        if reused {
            unit.fresh();
        } else {
            unit.finish(result.is_ok());
        }
        let diagnostic_context =
            if self.name.is_some() || diagnostics.message_format == MessageFormat::Json {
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
    ) -> Result<Products, CliError> {
        let _stage = observe::span("standalone.compile");
        let mode = if self.single_file {
            SourceMode::SingleFile
        } else {
            SourceMode::ModuleTree
        };
        let name = if self.kind == Kind::Lib {
            Some(
                self.stem()?
                    .to_str()
                    .ok_or_else(|| CliError::message(2, "expected a UTF-8 library name"))?,
            )
        } else {
            self.name.as_deref()
        };
        let mut session = SourceSession::with_std_modules(None, self.providers.iter(), cancel)
            .map_err(embedding_error)?;
        let contracts = self
            .contracts
            .bind(&mut session, Path::new("."), None, cancel)?;
        let libraries = self.libraries.capture(cancel)?;
        let mut options = self.script.options(cancel);
        let primary = self.kind.primary();
        options.retain_source = primary != Emit::Unit
            && paths.contains_key(&primary)
            && !self.single_file
            && !self.strip_debug;
        let overflow = options.lowering.overflow;
        let capture = unit
            .capture_driver()
            .capture_standalone(&session, &self.source, mode, name, cancel)
            .and_then(|capture| capture.with_libraries(libraries.inputs, overflow, cancel))
            .map_err(embedding_error)?;
        let mut inputs = capture.inputs().to_vec();
        inputs.extend(contracts);
        inputs.extend(libraries.files);

        let cache = if let Some(dir) = &self.incremental
            && paths.keys().any(|slot| slot.cacheable())
        {
            let fingerprint = capture.fingerprint(cancel).map_err(embedding_error)?;
            Some(Cache::open(dir, self, &fingerprint, paths, &options)?)
        } else {
            None
        };
        let cached = cache
            .as_ref()
            .map(|cache| cache.load(&libraries.names, cancel))
            .transpose()?
            .flatten();
        let mut products = if let Some(hit) = cached {
            observe::count("cache.exact", 1);
            hit
        } else {
            observe::count("cache.compile", 1);
            let driver = unit.driver();
            if self.kind == Kind::Lib {
                let library = capture
                    .compile_library(LibraryOutput::Files, overflow, cancel)
                    .map_err(embedding_error)?;
                Products::library(paths, library)
            } else {
                let checked = capture.compile(cancel).map_err(embedding_error)?;
                self.encode(driver, &checked, paths, &libraries.names, &options)?
            }
        };
        products.complete(self, paths, &inputs, cancel)?;
        if !products.reused
            && let Some(cache) = cache
        {
            cache.publish(&products, cancel)?;
        }
        Ok(products)
    }

    fn encode(
        &self,
        driver: Driver<'_>,
        capture: &Standalone,
        paths: &BTreeMap<Emit, PathBuf>,
        names: &BTreeMap<String, String>,
        options: &ArtifactOptions,
    ) -> Result<Products, CliError> {
        let _stage = observe::span("standalone.encode");
        let mut products = Products::default();
        if paths.keys().any(|output| *output != Emit::DepInfo) {
            let cancel = &options.lowering.cancel;
            let lowered = driver
                .lower(&capture.checked, &options.lowering)
                .map_err(embedding_error)?;
            if paths.contains_key(&Emit::Mir) {
                products.files.insert(
                    Emit::Mir,
                    lowered.render_mir().map_err(embedding_error)?.into_bytes(),
                );
            }
            let output = self.kind.primary();
            if let Some(path) = paths.get(&output)
                && let Some(kind) = self.kind.artifact()
            {
                let artifact = lowered
                    .into_artifact(options.retain_source)
                    .map_err(embedding_error)?;
                let delivery = Delivery::standalone(
                    &artifact,
                    kind,
                    capture.checked.module_identity().package(),
                    names,
                    self.verify_export,
                    cancel,
                )?;
                products.add_delivery(output, path, delivery);
            }
        }
        Ok(products)
    }
}
