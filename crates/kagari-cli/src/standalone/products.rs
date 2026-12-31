//! Plan static outputs before acquisition. Attach the companions actually
//! selected by lowering before rendering dep-info or replacing any files.

use super::{Compiler, Kind, dep_info, libraries};
use crate::{
    CliError,
    delivery::Delivery,
    embedding_error,
    report::{Report, product::Product},
};
use blake3::hash;
use clap::ValueEnum;
use kagari::{engine::source::units::LibraryUnit, error::EmbeddingError};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_package::storage::publication::Staged;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, mem,
    path::{Path, PathBuf},
    slice,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub(super) enum Emit {
    Unit,
    Metadata,
    Kbc,
    Kapp,
    Mir,
    DepInfo,
}

impl Emit {
    pub(super) fn cacheable(self) -> bool {
        !matches!(self, Self::Metadata | Self::DepInfo)
    }

    pub(super) fn extension(self) -> &'static str {
        match self {
            Self::Unit | Self::Metadata => "kmeta",
            Self::Kbc => "kbc",
            Self::Kapp => "kapp",
            Self::Mir => "mir",
            Self::DepInfo => "d",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Metadata => "metadata",
            Self::DepInfo => "dep-info",
            _ => self.extension(),
        }
    }
}

impl Compiler {
    pub(super) fn stem(&self) -> Result<&OsStr, CliError> {
        let stem = self
            .name
            .as_deref()
            .map(OsStr::new)
            .or_else(|| self.source.file_stem())
            .ok_or_else(|| CliError::message(2, "missing root name"))?;
        if !matches!(Path::new(stem).file_name(), Some(name) if name == stem) {
            return Err(CliError::message(2, "expected a simple root name"));
        }
        Ok(stem)
    }

    pub(super) fn outputs(&self) -> Result<BTreeMap<Emit, PathBuf>, CliError> {
        if !self.contracts.is_empty() && self.kind == Kind::App {
            return Err(CliError::message(
                2,
                "--host-contract requires --kind pkg or lib. Load the package in a configured embedding host.",
            ));
        }
        if self.kind == Kind::Lib && self.strip_debug {
            return Err(CliError::message(
                2,
                "--kind lib has no optional source to strip with --strip-debug",
            ));
        }
        if self.source.extension() != Some(OsStr::new("kgr")) {
            return Err(CliError::message(2, "expected a .kgr source file"));
        }
        let binary = self.kind.primary();
        let requested = if self.emit.is_empty() {
            slice::from_ref(&binary)
        } else {
            &self.emit
        };
        if self.verify_export && (self.kind == Kind::Lib || !requested.contains(&binary)) {
            return Err(CliError::message(
                2,
                "--verify-export requires a .kbc or .kapp output",
            ));
        }
        if self.output.is_some()
            && (requested.len() != 1 || (self.kind == Kind::Lib && requested != [Emit::Metadata]))
        {
            return Err(CliError::message(
                2,
                "-o requires exactly one output. For --kind lib select --emit metadata or use --out-dir.",
            ));
        }
        let stem = self.stem()?;
        let named = |extension: &str| {
            let mut filename = stem.to_owned();
            filename.push(".");
            filename.push(extension);
            filename
        };
        let directory = self.out_dir.clone().unwrap_or_else(|| {
            let source = self.source.parent().unwrap_or(Path::new("."));
            if requested.contains(&Emit::Unit) {
                source.join(named("unit"))
            } else {
                source.to_owned()
            }
        });
        let mut paths = BTreeMap::new();
        for &output in requested {
            let compatible = match output {
                Emit::Unit | Emit::Metadata => self.kind == Kind::Lib,
                Emit::Kbc | Emit::Kapp => output == binary,
                Emit::Mir => self.kind != Kind::Lib,
                Emit::DepInfo => true,
            };
            if !compatible {
                return Err(CliError::message(
                    2,
                    format!(
                        "--emit {} conflicts with the selected --kind",
                        output.label()
                    ),
                ));
            }
            let path = self.output.clone().unwrap_or_else(|| {
                if output == Emit::Unit {
                    directory.join(libraries::METADATA)
                } else {
                    directory.join(named(output.extension()))
                }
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
        if paths.contains_key(&Emit::Unit) {
            paths.remove(&Emit::Metadata);
        }
        Ok(paths)
    }
}

struct Companion {
    name: String,
    path: PathBuf,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Products {
    pub files: BTreeMap<Emit, Vec<u8>>,
    pub reused: bool,
    companions: Vec<Companion>,
}

impl Products {
    pub(super) fn companions(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        self.companions.iter().map(|file| file.bytes.as_slice())
    }

    pub(super) fn library(paths: &BTreeMap<Emit, PathBuf>, unit: LibraryUnit) -> Self {
        let mut products = Self::default();
        let name = unit.name().to_owned();
        let (metadata, implementation) = unit.into_parts();
        if let Some(path) = paths.get(&Emit::Unit) {
            products.files.insert(Emit::Unit, metadata);
            products.companions.push(Companion {
                name,
                path: path.with_file_name(libraries::IMPLEMENTATION),
                bytes: implementation,
            });
        } else if paths.contains_key(&Emit::Metadata) {
            products.files.insert(Emit::Metadata, metadata);
        }
        products
    }

    pub(super) fn add_delivery(&mut self, output: Emit, path: &Path, delivery: Delivery) {
        self.files.insert(output, delivery.root);
        for (name, bytes) in delivery.dependencies {
            // A supplier name is display metadata, never an output path.
            let path = path.with_file_name(format!("dep-{}.kbc", hash(&bytes)));
            self.companions.push(Companion { name, path, bytes });
        }
    }

    pub(super) fn complete(
        &mut self,
        compiler: &Compiler,
        paths: &BTreeMap<Emit, PathBuf>,
        inputs: &[PathBuf],
        cancel: &CancellationToken,
    ) -> Result<(), CliError> {
        if !self.companions.is_empty() && compiler.output.is_some() {
            return Err(CliError::message(
                2,
                "-o cannot publish companions. Use --out-dir.",
            ));
        }
        let targets = paths
            .values()
            .chain(self.companions.iter().map(|file| &file.path))
            .cloned()
            .collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        for target in &targets {
            if !seen.insert(target)
                || target
                    .canonicalize()
                    .is_ok_and(|path| inputs.contains(&path))
            {
                return Err(CliError::message(
                    2,
                    format!("conflicting output path {target:?}"),
                ));
            }
        }
        if paths.contains_key(&Emit::DepInfo) {
            self.files
                .insert(Emit::DepInfo, dep_info::render(&targets, inputs, cancel)?);
        }
        Ok(())
    }

    pub(super) fn publish(
        self,
        compiler: &Compiler,
        paths: &BTreeMap<Emit, PathBuf>,
        cancel: &CancellationToken,
        context: &str,
        report: &mut Report,
    ) -> Result<(), CliError> {
        let _stage = observe::span("standalone.publish");
        let check = || {
            cancel
                .check()
                .map_err(|_| embedding_error(EmbeddingError::Cancelled))
        };
        check()?;
        if compiler.out_dir.is_some() || paths.contains_key(&Emit::Unit) {
            let directory = paths
                .values()
                .next()
                .and_then(|path| path.parent())
                .expect("output directory");
            fs::create_dir_all(directory).map_err(|error| {
                CliError::message(1, format!("cannot create {}: {error}", directory.display()))
            })?;
        }
        let mut companions = Vec::new();
        for file in self.companions {
            check()?;
            let staged = Staged::write(&file.path, &file.bytes)?;
            companions.push((file.name, file.path, staged));
        }
        let mut prepared = Vec::new();
        for (output, bytes) in self.files {
            check()?;
            let path = &paths[&output];
            prepared.push((output, path, Staged::write(path, &bytes)?));
        }
        // The root binds supplier contents. Publish it only after its companions.
        check()?;
        let mut dependencies = Vec::new();
        for (name, path, staged) in companions {
            staged.replace(&path)?;
            dependencies.push((name, path));
        }
        for (output, path, staged) in prepared {
            staged.replace(path)?;
            let mut product = Product::standalone(context, output.label(), path);
            if output == compiler.kind.primary() {
                product.dependencies = mem::take(&mut dependencies);
            }
            report.products.push(product);
        }
        Ok(())
    }
}
