//! Explicit compilation requests shared by kgc and the kg build FILE shortcut.
mod dep_info;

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
    embedding_error,
    publication::Staged,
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

    /// Select the output files. Defaults to kbc for pkg and kapp for app.
    #[arg(long, value_enum, value_delimiter = ',')]
    emit: Vec<Emit>,

    /// Write a single output to this file.
    #[arg(short, long, conflicts_with = "out_dir", value_parser = file_path())]
    output: Option<PathBuf>,

    /// Create outputs in this directory. Defaults to the source directory.
    #[arg(long)]
    out_dir: Option<PathBuf>,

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
    let diagnostics = request
        .diagnostics
        .text_only("kgc")
        .unwrap_or_else(|error| error.exit());
    (request.run(&CancellationToken::default()), diagnostics)
}

pub(super) fn single_file(
    source: PathBuf,
    output: PathBuf,
    kind: ArtifactKind,
    script: ScriptBuild,
) -> Result<(), CliError> {
    Compiler {
        source,
        kind,
        single_file: true,
        name: None,
        providers: Selection::all(),
        emit: Vec::new(),
        output: Some(output),
        out_dir: None,
        strip_debug: true,
        script,
        diagnostics: OutputOptions::default(),
    }
    .run(&CancellationToken::default())
}

impl Compiler {
    fn outputs(&self) -> Result<BTreeMap<Emit, PathBuf>, CliError> {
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

    fn run(&self, cancel: &CancellationToken) -> Result<(), CliError> {
        let paths = self.outputs()?;
        cancel
            .check()
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        let mode = if self.single_file {
            SourceMode::SingleFile
        } else {
            SourceMode::ModuleTree
        };
        let session = SourceSession::with_std_modules(None, self.providers.iter(), cancel)
            .map_err(embedding_error)?;
        let capture = session
            .compile_standalone(&self.source, mode, self.name.as_deref(), cancel)
            .map_err(embedding_error)?;
        let products = self.encode(&capture, &paths, cancel)?;
        self.publish(&paths, products, cancel)
    }

    fn encode(
        &self,
        capture: &Standalone,
        paths: &BTreeMap<Emit, PathBuf>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<Emit, Vec<u8>>, CliError> {
        let mut products = BTreeMap::new();
        if paths.contains_key(&Emit::DepInfo) {
            let targets = paths.values().cloned().collect::<Vec<_>>();
            products.insert(
                Emit::DepInfo,
                dep_info::render(&targets, &capture.inputs, cancel)?,
            );
        }
        if paths.keys().any(|output| *output != Emit::DepInfo) {
            let options = self.script.options(cancel);
            let lowered = capture
                .checked
                .lower(&options.lowering)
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
            prepared.push((path, Staged::write(path, &bytes)?));
        }
        cancel
            .check()
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        for (path, staged) in prepared {
            staged.replace(path)?;
            println!("built {}", path.display());
        }
        Ok(())
    }
}
