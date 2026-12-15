//! Encode a complete, ordered delivery before entering the publication lock.

use crate::CliError;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{ArtifactKind, CompactArtifact};
use kagari_package::snapshot::ProgramInputs;
use std::collections::BTreeMap;

pub(super) struct Delivery {
    pub root: Vec<u8>,
    pub dependencies: Vec<(String, Vec<u8>)>,
}

impl Delivery {
    pub fn encode(
        inputs: &ProgramInputs,
        artifact: &CompactArtifact,
        kind: ArtifactKind,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        if kind == ArtifactKind::Application {
            let root = artifact
                .to_application_bytes(cancel)
                .map_err(|error| CliError::message(1, error.to_string()))?;
            return Ok(Self {
                root,
                dependencies: Vec::new(),
            });
        }
        let packages = artifact
            .to_packages(cancel)
            .map_err(|error| CliError::message(1, error.to_string()))?;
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
        let mut packages = packages.into_iter();
        let root = packages
            .next()
            .filter(|package| {
                package.root && package.id == inputs.root().family.package_id().as_str()
            })
            .ok_or_else(|| CliError::message(1, "missing selected root in bytecode output"))?;
        let mut dependencies = Vec::new();
        for package in packages {
            let &name = captured.get(&package.id).ok_or_else(|| {
                CliError::message(1, "bytecode dependency outside captured project")
            })?;
            dependencies.push((name.to_owned(), package.bytes));
        }
        Ok(Self {
            root: root.bytes,
            dependencies,
        })
    }

    /// Apply ordinary bounded artifact admission to the entire set.
    pub fn verify(&self, kind: ArtifactKind, cancel: &CancellationToken) -> Result<(), CliError> {
        let deps: Vec<_> = self
            .dependencies
            .iter()
            .map(|(_, bytes)| bytes.as_slice())
            .collect();
        let artifact = CompactArtifact::from_bytes_with_dependencies(&self.root, &deps, cancel)
            .map_err(|error| CliError::message(1, format!("invalid build delivery: {error}")))?;
        if artifact.kind() != kind {
            return Err(CliError::message(1, "unexpected build delivery kind"));
        }
        Ok(())
    }
}
