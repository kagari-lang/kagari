//! Flat sections with checked, contiguous ranges. A section digest identifies
//! canonical local records. It never establishes installation authority.

use super::{Digest, manifest};
use crate::artifact::ArtifactKind;
use crate::wire::{
    Error, check_cancel,
    io::{Budget, Input, Output, reserve},
    require,
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use std::{ops::Range, str::from_utf8};

const PACKAGE: [u8; 4] = *b"KPKG";
const APPLICATION: [u8; 4] = *b"KAPP";
const LIBRARY: [u8; 4] = *b"KLIB";
const PLATFORM: [u8; 4] = *b"KSYS";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Role {
    Root,
    Application,
    Library,
    Platform,
}

impl Role {
    pub(super) fn realizations(self, package: usize, owner: usize, root: usize) -> bool {
        package == 0
            && (self == Self::Platform
                || matches!(self, Self::Root | Self::Application) && owner != root)
    }

    fn magic(self) -> [u8; 4] {
        match self {
            Self::Root => PACKAGE,
            Self::Application => APPLICATION,
            Self::Library => LIBRARY,
            Self::Platform => PLATFORM,
        }
    }

    fn read(bytes: &[u8]) -> Result<Self, Error> {
        match bytes.first_chunk::<4>().copied() {
            Some(PACKAGE) => Ok(Self::Root),
            Some(APPLICATION) => Ok(Self::Application),
            Some(LIBRARY) => Ok(Self::Library),
            Some(PLATFORM) => Ok(Self::Platform),
            _ => Err(Error::BadMagic),
        }
    }

    pub(super) fn check_file(self, bytes: &[u8], id: &PackageId) -> Result<(), Error> {
        require(Self::read(bytes)? == self, "unexpected build delivery kind")?;
        let id = id.as_str().as_bytes();
        require(
            bytes[4..]
                .strip_prefix(&(id.len() as u64).to_le_bytes())
                .is_some_and(|tail| tail.starts_with(id)),
            "unexpected build delivery identity",
        )
    }

    pub(super) fn kind(self) -> ArtifactKind {
        match self {
            Self::Application => ArtifactKind::Application,
            _ => ArtifactKind::Package,
        }
    }
}

pub(crate) fn detect(bytes: &[u8]) -> Result<ArtifactKind, Error> {
    Ok(Role::read(bytes)?.kind())
}

pub(super) fn digest(bytes: &[u8], cancel: &CancellationToken) -> Result<Digest, Error> {
    let mut hash = Hasher::new_derive_key("kagari compact local record");
    for chunk in bytes.chunks(16384) {
        check_cancel(cancel)?;
        hash.update(chunk);
    }
    Ok(*hash.finalize().as_bytes())
}

/// The key of a section is independent of its position. An ordinal is
/// meaningful only in the directory named by the supplier commitment.
pub(super) struct Section {
    range: Range<usize>,
}

pub(super) struct Directory<'a> {
    pub(super) role: Role,
    pub(super) id: PackageId,
    pub(super) graph: &'a [u8],
    pub(super) key: Digest,
    pub(super) entries: Vec<Section>,
    pool: Vec<u8>,
}

impl<'a> Directory<'a> {
    pub(super) fn bytes(&self, section: &Section) -> &[u8] {
        &self.pool[section.range.clone()]
    }

    pub(super) fn expanded_len(&self) -> usize {
        self.pool.len()
    }

    pub(super) fn parse(
        bytes: &'a [u8],
        cancel: &CancellationToken,
        admit: impl FnOnce(Role, &PackageId, Digest) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let role = Role::read(bytes)?;
        let budget = Budget::new(bytes.len());
        let mut input = Input::new(&bytes[4..], cancel, &budget);
        let size = usize::try_from(input.q()?).map_err(|_| Error::Limit("package length"))?;
        let id = PackageId::new(
            from_utf8(input.take(size)?).map_err(|_| Error::Invalid("package identity UTF-8"))?,
        );
        require(!id.is_empty(), "empty package identity")?;
        let graph_len = input.w()? as usize;
        require(
            (role == Role::Library) == (graph_len == 0),
            "missing or unexpected link manifest",
        )?;
        let graph = input.take(graph_len)?;
        let key: Digest = input.fixed()?;
        admit(role, &id, key)?;
        let mut pool = Vec::new();
        manifest::unpack_blocks(&mut input, &mut pool)?;
        require(digest(&pool, cancel)? == key, "archive section digest")?;
        let mut data = Input::new(&pool, cancel, &budget);
        let mut entries = Vec::new();
        while !data.bytes.is_empty() {
            check_cancel(cancel)?;
            let len = data.u()? as usize;
            let bytes = data.take(len)?;
            require(matches!(bytes.first(), Some(0 | 1)), "archive record tag")?;
            let end = pool.len() - data.bytes.len();
            reserve(&mut entries, 1)?;
            entries.push(Section {
                range: end - len..end,
            });
        }
        Ok(Self {
            role,
            id,
            graph,
            pool,
            key,
            entries,
        })
    }
}

pub(super) fn write(
    role: Role,
    id: &PackageId,
    graph: &[u8],
    pool: &[u8],
    key: Digest,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    let mut out = Output::new(cancel);
    out.bytes(&role.magic())?;
    out.q(id.as_str().len() as u64)?;
    out.bytes(id.as_str().as_bytes())?;
    out.w(u32::try_from(graph.len()).map_err(|_| Error::Limit("stored manifest length"))?)?;
    out.bytes(graph)?;
    out.bytes(&key)?;
    manifest::pack_blocks(pool, &mut out)?;
    Ok(out.bytes)
}
