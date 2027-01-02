//! F1–F5 delivery, supplier selection and record partitioning.
//! Platform directories cache immutable bytes and their actual relocation
//! bindings. They never cache an admission decision for a caller.

mod approval;
mod directory;
pub(super) mod emit;
mod header;
mod link;
pub(super) mod manifest;

use self::{
    directory::{Directory, Role},
    header::{Header, Subject},
};
use super::{Error, check_cancel, decode::DebugSection, io::Budget, require};
use crate::{
    artifact::{self, ArtifactKind},
    program::{
        CompactProgram,
        contract::{ServiceRole, Shape},
    },
    verify::VerifiedCompactProgram,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_image_data::IMAGES;
use std::{collections::HashMap, sync::OnceLock};

type Digest = [u8; 32];

pub(crate) fn detect(bytes: &[u8]) -> Result<ArtifactKind, Error> {
    directory::detect(bytes)
}

/// Check the emitted directory prefix without inflating the manifest or pools.
pub(crate) fn check_file(
    bytes: &[u8],
    kind: ArtifactKind,
    root: bool,
    id: &PackageId,
) -> Result<(), Error> {
    let role = match (root, kind) {
        (true, ArtifactKind::Package) => Role::Root,
        (true, ArtifactKind::Application) => Role::Application,
        (false, ArtifactKind::Package) => Role::Library,
        (false, ArtifactKind::Application) => {
            return Err(Error::Invalid("unexpected dependencies"));
        }
    };
    role.check_file(bytes, id)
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
            _ => program.modules[program.root.index()].package().clone(),
        }
    }

    fn supplier<'a>(&self, owner: &'a ModuleIdentity) -> Option<&'a str> {
        let group = match owner.package().as_str() {
            "kagari-core" | "kagari-alloc" => "core",
            "kagari-std" => match owner.segment(0)? {
                "binary" | "hex" | "base64" => "bytes",
                root => root,
            },
            _ => return None,
        };
        (!matches!(self, Self::Platform(name) if *name == group)).then_some(group)
    }
}

struct Platform<'a> {
    directory: Directory<'a>,
    header: Header,
    subjects: Vec<Subject>,
    owners: HashMap<ModuleIdentity, usize>,
    functions: HashMap<ConcreteFunctionIdentity, usize>,
}

impl<'a> Platform<'a> {
    fn new(group: &str, bytes: &'a [u8], cancel: &CancellationToken) -> Result<Self, Error> {
        let bytes = artifact::payload(bytes)?;
        let directory = Directory::parse(bytes, cancel, |role, id, _| {
            require(
                role == Role::Platform && id == group,
                "platform product identity",
            )
        })?;
        let expanded = manifest::unpack(directory.graph, cancel)?;
        let budget = Budget::new(expanded.len());
        budget.credit(directory.expanded_len());
        let (header, mut extras) = Header::read(&expanded, &directory, cancel, &budget)?;
        extras.section_frames(|_, _| Ok(()))?;
        extras.finish()?;
        let mut subjects = vec![None; directory.entries.len()];
        for (subject, location) in header.records() {
            check_cancel(cancel)?;
            if location.supplier != 0 {
                continue;
            }
            let slot = subjects
                .get_mut(location.ordinal)
                .ok_or(Error::Invalid("platform record ordinal"))?;
            require(slot.replace(subject).is_none(), "duplicate platform record")?;
        }
        let subjects = subjects
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Invalid("missing platform record"))?;
        let owners = header
            .tables
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.clone(), i))
            .collect();
        let functions = header
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.identity.clone(), i))
            .collect::<HashMap<_, _>>();
        require(
            functions.len() == header.functions.len(),
            "duplicate platform application",
        )?;
        Ok(Self {
            directory,
            header,
            subjects,
            owners,
            functions,
        })
    }

    fn candidate(&self, header: &Header, subject: Subject) -> Option<usize> {
        let item = match subject {
            Subject::Module(i) => Subject::Module(*self.owners.get(&header.tables.modules[i])?),
            Subject::Body(i) => Subject::Body(*self.functions.get(&header.functions[i].identity)?),
        };
        let location = self.header.location(item);
        (location.supplier == 0).then_some(location.ordinal)
    }

    fn approved(&self, ordinal: usize, header: &Header, subject: Subject) -> bool {
        self.subjects
            .get(ordinal)
            .is_some_and(|&id| header.same_binding(subject, &self.header, id))
    }
}

/// Each immutable product owns a lazy, callback-free directory. Offline
/// generation uses a separate catalog of the already built prerequisites.
pub(crate) struct Catalog<'a> {
    images: HashMap<&'a str, Image<'a>>,
}

struct Image<'a> {
    bytes: &'a [u8],
    index: OnceLock<Platform<'a>>,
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

    fn platform(
        &self,
        group: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<&Platform<'a>>, Error> {
        let Some(image) = self.images.get(group) else {
            return Ok(None);
        };
        check_cancel(cancel)?;
        let index = if let Some(index) = image.index.get() {
            index
        } else {
            let directory = Platform::new(group, image.bytes, cancel)?;
            image.index.get_or_init(|| directory)
        };
        Ok(Some(index))
    }
}

pub(crate) fn installed() -> &'static Catalog<'static> {
    static CATALOG: OnceLock<Catalog<'static>> = OnceLock::new();
    CATALOG.get_or_init(|| Catalog::new(IMAGES))
}

/// Only an immutable verified graph can supply predecoded relocations.
#[derive(Clone, Copy)]
pub(crate) enum Input<'a> {
    Raw(&'a CompactProgram),
    Verified(&'a VerifiedCompactProgram),
}

impl<'a> Input<'a> {
    fn program(self) -> &'a CompactProgram {
        match self {
            Self::Raw(program) => program,
            Self::Verified(verified) => verified.program(),
        }
    }
}

pub(crate) fn encode(
    input: Input<'_>,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<OutputFile>, Error> {
    emit::encode(input, delivery, catalog, cancel).map(|(files, _)| files)
}

pub(crate) fn encode_verified(
    program: &VerifiedCompactProgram,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<(Vec<OutputFile>, bool), Error> {
    emit::encode(Input::Verified(program), delivery, catalog, cancel)
}

/// Local admission choice for F6 Debug, never an attribute of the delivery.
#[derive(Clone, Copy)]
pub(crate) enum DebugPolicy {
    Eager,
    Defer,
    Discard,
}

pub(crate) struct Linked {
    pub(crate) program: CompactProgram,
    pub(crate) debug: DebugSection,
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
    decode_with_debug(bytes, deps, catalog, DebugPolicy::Eager, cancel)
}

pub(crate) fn decode_with_debug(
    bytes: &[u8],
    deps: &[&[u8]],
    catalog: &Catalog<'_>,
    policy: DebugPolicy,
    cancel: &CancellationToken,
) -> Result<Linked, Error> {
    link::decode(bytes, deps, catalog, policy, cancel)
}

fn check_application(program: &CompactProgram) -> Result<(), Error> {
    require(
        program.entry.is_some(),
        "application requires a root main entry",
    )?;
    for module in &program.modules {
        require(
            module.host_fields.is_empty(),
            "application requires a custom Host type",
        )?;
        for layout in &module.layouts {
            if let Shape::Service { binding, role, .. } = &layout.shape {
                require(
                    *role != ServiceRole::Host
                        && Delivery::Application.supplier(&binding.owner).is_some(),
                    "application requires a custom Host or Native provider",
                )?;
            }
        }
        for import in &module.native_imports {
            require(
                Delivery::Application
                    .supplier(import.instance.module())
                    .is_some(),
                "application requires a custom Native binding",
            )?;
        }
    }
    Ok(())
}
