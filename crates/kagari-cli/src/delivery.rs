//! Encode and admit a root and its exact ordered suppliers before publication.

use crate::{CliError, embedding_error};
use kagari::error::EmbeddingError;
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::artifact::{ArtifactKind, CompactArtifact};
use kagari_package::snapshot::ProgramInputs;
use std::collections::BTreeMap;

pub(super) struct Delivery {
    pub root: Vec<u8>,
    pub dependencies: Vec<(String, Vec<u8>)>,
}

impl Delivery {
    pub fn project(
        inputs: &ProgramInputs,
        artifact: &CompactArtifact,
        kind: ArtifactKind,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        let captured: BTreeMap<_, _> = inputs
            .packages()
            .keys()
            .map(|selection| {
                (
                    selection.family.package_id().as_str().to_owned(),
                    selection.family.name(),
                )
            })
            .collect();
        Self::encode(
            artifact,
            kind,
            &inputs.root().family.package_id(),
            &captured,
            cancel,
        )
    }

    pub fn encode(
        artifact: &CompactArtifact,
        kind: ArtifactKind,
        owner: &PackageId,
        names: &BTreeMap<String, impl AsRef<str>>,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        let _stage = observe::span("delivery.encode");
        if kind == ArtifactKind::Application {
            let root = artifact
                .to_application_bytes(cancel)
                .map_err(|error| failure(cancel, error.to_string()))?;
            return Ok(Self {
                root,
                dependencies: Vec::new(),
            });
        }
        let packages = artifact
            .to_packages(cancel)
            .map_err(|error| failure(cancel, error.to_string()))?;
        let mut packages = packages.into_iter();
        let root = packages
            .next()
            .filter(|package| package.root && package.id == owner.as_str())
            .ok_or_else(|| CliError::message(1, "missing selected root in bytecode output"))?;
        let mut dependencies = Vec::new();
        for package in packages {
            let name = names.get(&package.id).ok_or_else(|| {
                CliError::message(
                    1,
                    format!(
                        "bytecode dependency outside captured inputs: {}",
                        package.id
                    ),
                )
            })?;
            dependencies.push((name.as_ref().to_owned(), package.bytes));
        }
        Ok(Self {
            root: root.bytes,
            dependencies,
        })
    }

    /// Apply ordinary bounded artifact admission to the entire set.
    pub fn verify(&self, kind: ArtifactKind, cancel: &CancellationToken) -> Result<(), CliError> {
        let _stage = observe::span("delivery.verify");
        let deps: Vec<_> = self
            .dependencies
            .iter()
            .map(|(_, bytes)| bytes.as_slice())
            .collect();
        admit(&self.root, &deps, kind, cancel)?;
        Ok(())
    }

    /// Replay bytecode only after admitting the entire supplier pool. Recover
    /// display names from the current inputs in to_packages identity order.
    pub fn replay(
        root: &[u8],
        deps: &[&[u8]],
        kind: ArtifactKind,
        names: &BTreeMap<String, String>,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        let _stage = observe::span("delivery.replay");
        let artifact = admit(root, deps, kind, cancel).ok()?;
        let mut selected = BTreeMap::new();
        if kind == ArtifactKind::Package {
            for module in &artifact.program().program().modules {
                cancel.check().ok()?;
                let owner = module.identity.package();
                if let Some(name) = names.get(owner.as_str()) {
                    selected.insert(owner, name);
                }
            }
        }
        if selected.len() != deps.len() {
            return None;
        }
        Some(Self {
            root: root.to_vec(),
            dependencies: selected
                .into_values()
                .zip(deps)
                .map(|(name, bytes)| (name.clone(), bytes.to_vec()))
                .collect(),
        })
    }
}

fn admit(
    root: &[u8],
    deps: &[&[u8]],
    kind: ArtifactKind,
    cancel: &CancellationToken,
) -> Result<CompactArtifact, CliError> {
    let artifact = CompactArtifact::from_bytes_with_dependencies(root, deps, cancel)
        .map_err(|error| failure(cancel, format!("invalid build delivery: {error}")))?;
    if artifact.kind() != kind {
        return Err(CliError::message(1, "unexpected build delivery kind"));
    }
    Ok(artifact)
}

fn failure(cancel: &CancellationToken, message: String) -> CliError {
    if cancel.check().is_err() {
        embedding_error(EmbeddingError::Cancelled)
    } else {
        CliError::message(1, message)
    }
}
