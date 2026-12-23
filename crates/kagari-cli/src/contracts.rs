//! Explicit provider inputs and bounded reads shared by project commands and kg compile.

use crate::{CliError, embedding_error};
use clap::Args;
use kagari::{Error, engine::source::SourceSession, error::EmbeddingError, module::HostContract};
use kagari_base::{cancellation::CancellationToken, identifier::is_package_alias};
use kagari_package::project::ProjectDiscovery;
use std::{
    fs::{self, File},
    io::{Error as IoError, Read},
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
#[group(id = "contracts", multiple = true)]
pub(crate) struct Contracts {
    /// Bind exported Host declarations to one root package (repeatable).
    #[arg(long = "host-contract", value_name = "ALIAS=PATH")]
    bindings: Vec<Binding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub alias: String,
    pub path: PathBuf,
}

impl FromStr for Binding {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (alias, path) = value
            .split_once('=')
            .filter(|(alias, path)| is_package_alias(alias) && !path.is_empty())
            .ok_or("expected ALIAS=PATH")?;
        Ok(Self {
            alias: alias.to_owned(),
            path: path.into(),
        })
    }
}

impl Contracts {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub fn check_project(&self, project: &ProjectDiscovery) -> Result<(), CliError> {
        if self.is_empty() {
            return Ok(());
        }
        if project.roots.len() != 1 {
            return Err(CliError::message(
                2,
                "--host-contract requires exactly one selected package; use -p NAME",
            ));
        }
        let member = project.roots.keys().next().expect("one selected package");
        let root = &project.graph.members()[member];
        let dependencies = project.graph.packages()[root].dependencies();
        for binding in &self.bindings {
            if dependencies.contains_key(&binding.alias) {
                return Err(CliError::message(
                    2,
                    format!(
                        "--host-contract alias {:?} conflicts with a manifest dependency of {}",
                        binding.alias,
                        root.family.name()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Bind before compilation or reuse. Return the physical inputs for dep-info.
    pub fn bind(
        &self,
        session: &mut SourceSession,
        cwd: &Path,
        boundary: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Vec<PathBuf>, CliError> {
        let mut inputs = Vec::new();
        for binding in &self.bindings {
            cancel
                .check()
                .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
            let failure = |reason: String| {
                CliError::message(
                    1,
                    format!(
                        "cannot load Host contract {:?} from {:?}: {reason}",
                        binding.alias, binding.path,
                    ),
                )
            };
            let path = cwd
                .join(&binding.path)
                .canonicalize()
                .map_err(|error| failure(error.to_string()))?;
            if boundary.is_some_and(|root| !path.starts_with(root)) {
                return Err(CliError::message(
                    2,
                    format!("Host contract {path:?} is outside --input-root"),
                ));
            }
            let contract = read(&path, HostContract::MAX_BYTES, cancel)
                .and_then(|bytes| HostContract::from_bytes(&bytes, cancel))
                .map_err(|error| {
                    if error.is_cancelled() {
                        embedding_error(EmbeddingError::Cancelled)
                    } else {
                        failure(error.to_string())
                    }
                })?;
            session
                .bind_host_contract(&binding.alias, contract, cancel)
                .map_err(embedding_error)?;
            inputs.push(path);
        }
        Ok(inputs)
    }
}

pub(super) fn read(
    path: &Path,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    if !fs::metadata(path)?.is_file() {
        return Err(Error::Configuration("expected a regular file".into()));
    }
    let mut file = File::open(path)?.take(limit as u64 + 1);
    let mut bytes = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        cancel.check()?;
        let len = file.read(&mut chunk)?;
        if len == 0 {
            return Ok(bytes);
        }
        if len > limit - bytes.len() {
            return Err(Error::Configuration(format!("input exceeds {limit} bytes")));
        }
        bytes.try_reserve(len).map_err(IoError::other)?;
        bytes.extend_from_slice(&chunk[..len]);
    }
}
