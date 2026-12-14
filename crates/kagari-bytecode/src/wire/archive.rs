//! Link manifest, immutable record storage and relocation. The dense KBC2
//! encoding remains the canonical executable fingerprint input.

mod directory;
mod emit;
mod link;
mod manifest;
mod relocate;

use self::directory::{Directory, Role};
use super::{Error, MAX_FILE_BYTES, bounds::require, check_cancel};
use crate::{
    artifact::{self, ArtifactKind},
    program::CompactProgram,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_image_data::IMAGES;
use std::{
    collections::{BTreeSet, HashMap},
    iter,
    sync::{Arc, OnceLock},
};

type Digest = [u8; 32];

pub(crate) fn detect(bytes: &[u8]) -> Result<ArtifactKind, Error> {
    directory::detect(bytes)
}

pub(crate) struct OutputFile {
    pub(crate) id: String,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(crate) enum Delivery<'a> {
    Package,
    Application,
    Platform(&'a str),
}

impl Delivery<'_> {
    fn root_id(self, program: &CompactProgram) -> PackageId {
        match self {
            Self::Platform(group) => PackageId::new(group),
            _ => program.modules[program.root.index()]
                .identity
                .package()
                .clone(),
        }
    }

    fn supplier<'a>(&self, owner: &'a ModuleIdentity) -> Option<&'a str> {
        let group = match owner.package().as_str() {
            "kagari-core" | "kagari-alloc" => "core",
            "kagari-std" => owner.segment(0)?,
            _ => return None,
        };
        (!matches!(self, Self::Platform(name) if *name == group)).then_some(group)
    }

    fn external<'a>(&self, owner: &'a ModuleIdentity, root: &PackageId) -> Option<&'a PackageId> {
        let id = owner.package();
        (matches!(self, Self::Package) && id != root && id.as_str().starts_with("source-package:"))
            .then_some(id)
    }
}

/// A consumer can demand an instance of a foreign generic. Search the
/// defining group first, then only groups in this exact platform selection.
/// Section storage never changes the logical owner of a declaration.
struct Suppliers<'a, 'b> {
    delivery: Delivery<'a>,
    catalog: &'a Catalog<'b>,
    available: BTreeSet<&'a str>,
}

impl<'a, 'b> Suppliers<'a, 'b> {
    fn new(program: &'a CompactProgram, delivery: Delivery<'a>, catalog: &'a Catalog<'b>) -> Self {
        let available = program
            .modules
            .iter()
            .filter_map(|module| delivery.supplier(&module.identity))
            .filter(|name| catalog.images.contains_key(name))
            .collect();
        Self {
            delivery,
            catalog,
            available,
        }
    }

    fn platform(
        &self,
        owner: &ModuleIdentity,
        key: &Digest,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Option<(PackageId, u32)>, Error> {
        let Some(primary) = self.delivery.supplier(owner) else {
            return Ok(None);
        };
        for name in iter::once(primary).chain(
            self.available
                .iter()
                .copied()
                .filter(|name| *name != primary),
        ) {
            if let Some(directory) = self.catalog.directory(name, cancel)?
                && let Some(section) = directory.find(key)
                && directory.bytes(section) == bytes
            {
                return Ok(Some((PackageId::new(name), section.ordinal)));
            }
        }
        Ok(None)
    }
}

/// Each immutable product owns a lazy, callback-free directory. Offline
/// generation uses a separate catalog of the already built prerequisites.
pub(crate) struct Catalog<'a> {
    images: HashMap<&'a str, Image<'a>>,
}

struct Image<'a> {
    bytes: &'a [u8],
    index: OnceLock<Directory<'a>>,
}

impl<'a> Catalog<'a> {
    pub(crate) fn new(products: &[(&'a str, &'a [u8])]) -> Self {
        Self {
            images: products
                .iter()
                .map(|&(name, bytes)| {
                    (
                        name,
                        Image {
                            bytes,
                            index: OnceLock::new(),
                        },
                    )
                })
                .collect(),
        }
    }

    fn directory(
        &self,
        group: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<&Directory<'a>>, Error> {
        let Some(image) = self.images.get(group) else {
            return Ok(None);
        };
        check_cancel(cancel)?;
        let index = if let Some(index) = image.index.get() {
            index
        } else {
            let bytes = artifact::payload(image.bytes)?;
            let mut remaining = MAX_FILE_BYTES;
            let directory = Directory::parse(bytes, cancel, &mut remaining)?;
            require(
                directory.role == Role::Platform && directory.id == group,
                "platform product identity",
            )?;
            image.index.get_or_init(|| directory)
        };
        Ok(Some(index))
    }
}

pub(crate) fn installed() -> &'static Catalog<'static> {
    static CATALOG: OnceLock<Catalog<'static>> = OnceLock::new();
    CATALOG.get_or_init(|| Catalog::new(IMAGES))
}

pub(crate) fn encode(
    program: &CompactProgram,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<OutputFile>, Error> {
    emit::encode(program, delivery, catalog, cancel)
}

/// Only exact declaration sections of immutable suppliers can contribute
/// a seal. The indices refer to this relocation, never to a later graph.
#[derive(Default)]
pub(crate) struct IntrinsicChecks(Vec<Option<Arc<OnceLock<()>>>>);

impl IntrinsicChecks {
    pub(crate) fn reusable(&self, index: usize) -> bool {
        self.0
            .get(index)
            .and_then(Option::as_ref)
            .is_some_and(|seal| seal.get().is_some())
    }

    pub(crate) fn commit(&self) {
        for seal in self.0.iter().flatten() {
            seal.get_or_init(|| ());
        }
    }
}

pub(crate) struct Linked {
    pub(crate) checks: IntrinsicChecks,
    pub(crate) program: CompactProgram,
    pub(crate) evidence_digest: Digest,
    pub(crate) kind: ArtifactKind,
    pub(crate) provider: Option<String>,
    pub(crate) summary: Vec<String>,
}

pub(crate) fn decode(
    bytes: &[u8],
    deps: &[&[u8]],
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Linked, Error> {
    link::decode(bytes, deps, catalog, cancel)
}

fn check_application(program: &CompactProgram) -> Result<(), Error> {
    require(
        program.exports.entry.is_some(),
        "application requires a root main entry",
    )?;
    for module in &program.modules {
        require(
            module.external_types.is_empty(),
            "application requires a custom Host type",
        )?;
        if Delivery::Application.supplier(&module.identity).is_none() {
            require(
                module.contract.native_declarations.is_empty() && module.host_fields.is_empty(),
                "application requires a custom Host or Native provider",
            )?;
        }
        for import in &module.native_imports {
            require(
                Delivery::Application
                    .supplier(import.binding.module())
                    .is_some(),
                "application requires a custom Native binding",
            )?;
        }
    }
    Ok(())
}
