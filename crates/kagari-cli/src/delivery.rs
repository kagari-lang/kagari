//! Publish controlled fresh encodings and independently admit cached deliveries.

use crate::{CliError, embedding_error};
use kagari::{
    engine::source::driver::incremental::{ExportPolicy, PackageProduct, encode_delivery},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::{
    artifact::{AdmissionMode, ArtifactKind, CompactArtifact, PackageBytes, verify_delivery},
    verify::VerifiedCompactProgram,
};
use kagari_package::snapshot::ProgramInputs;
use std::{collections::BTreeMap, num::NonZeroUsize};

pub(super) struct Delivery {
    pub root: Vec<u8>,
    pub dependencies: Vec<(String, Vec<u8>)>,
}

/// Only a checked, unmodified encoding can enter project publication.
pub(super) struct Encoded(ArtifactKind, Delivery);

impl Encoded {
    pub fn into_delivery(self, kind: ArtifactKind) -> Result<Delivery, CliError> {
        if self.0 != kind {
            return Err(CliError::message(1, "unexpected build delivery kind"));
        }
        Ok(self.1)
    }
}

fn export_policy<'a>(
    owner: &'a PackageId,
    suppliers: &'a BTreeMap<String, String>,
    verify_export: bool,
) -> ExportPolicy<'a> {
    ExportPolicy {
        owner,
        suppliers,
        verify: verify_export || cfg!(any(test, debug_assertions)),
    }
}

impl Delivery {
    pub const ADMISSION: AdmissionMode = AdmissionMode::Tooling;

    pub fn project(
        inputs: &ProgramInputs,
        product: &mut PackageProduct,
        kind: ArtifactKind,
        verify_export: bool,
        cancel: &CancellationToken,
    ) -> Result<(Encoded, Option<Vec<u8>>), CliError> {
        let captured: BTreeMap<_, _> = inputs
            .packages()
            .keys()
            .map(|selection| {
                (
                    selection.family.package_id().as_str().to_owned(),
                    selection.family.name().to_owned(),
                )
            })
            .collect();
        let owner = inputs.root().family.package_id();
        let policy = export_policy(&owner, &captured, verify_export);
        let (packages, record) = product
            .encode_delivery(kind, policy, cancel)
            .map_err(|error| failure(cancel, error.to_string()))?;
        let delivery = Self::from_packages(packages, &captured)?;
        Ok((Encoded(kind, delivery), record))
    }

    pub fn standalone(
        artifact: &CompactArtifact,
        kind: ArtifactKind,
        owner: &PackageId,
        names: &BTreeMap<String, String>,
        verify_export: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        let policy = export_policy(owner, names, verify_export);
        let packages = encode_delivery(artifact, kind, policy, cancel)
            .map_err(|error| failure(cancel, error.to_string()))?;
        Self::from_packages(packages, names)
    }

    fn from_packages(
        packages: Vec<PackageBytes>,
        names: &BTreeMap<String, String>,
    ) -> Result<Self, CliError> {
        let mut packages = packages.into_iter();
        let root = packages
            .next()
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
            dependencies.push((name.clone(), package.bytes));
        }
        Ok(Self {
            root: root.bytes,
            dependencies,
        })
    }

    /// Apply ordinary bounded artifact admission to the entire set.
    pub fn verify(
        &self,
        kind: ArtifactKind,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<VerifiedCompactProgram, CliError> {
        let _stage = observe::span("delivery.verify");
        let deps: Vec<_> = self
            .dependencies
            .iter()
            .map(|(_, bytes)| bytes.as_slice())
            .collect();
        let (actual, result) = verify_delivery(&self.root, &deps, Self::ADMISSION, jobs, cancel)
            .map_err(|error| failure(cancel, format!("invalid build delivery: {error}")))?;
        if actual != kind {
            return Err(CliError::message(1, "unexpected build delivery kind"));
        }
        Ok(result)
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
