//! Flat sections with checked, contiguous ranges. A section digest identifies
//! canonical local records. It never establishes installation authority.

use super::{Digest, manifest};
use crate::artifact::ArtifactKind;
use crate::wire::{
    Error,
    bounds::{limit, require},
    check_cancel,
    io::{Input, Output},
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_exec::decode_limits::{MAX_FUNCTIONS, MAX_MODULES};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, OnceLock},
};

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
    pub(super) key: Digest,
    pub(super) ordinal: u32,
    pub(super) canonical: OnceLock<()>,
    pub(super) verified: OnceLock<Arc<OnceLock<()>>>,
}

pub(super) struct Directory<'a> {
    pub(super) role: Role,
    pub(super) id: PackageId,
    pub(super) graph: &'a [u8],
    pub(super) key: Digest,
    pub(super) entries: Vec<Section>,
    pool: Vec<u8>,
    positions: HashMap<Digest, u32>,
}

impl<'a> Directory<'a> {
    pub(super) fn find(&self, key: &Digest) -> Option<&Section> {
        self.entries.get(*self.positions.get(key)? as usize)
    }

    pub(super) fn bytes(&self, section: &Section) -> &[u8] {
        &self.pool[section.range.clone()]
    }

    pub(super) fn parse(
        bytes: &'a [u8],
        cancel: &CancellationToken,
        remaining: &mut usize,
    ) -> Result<Self, Error> {
        let role = Role::read(bytes)?;
        let mut input = Input::new(&bytes[4..], cancel);
        let id: PackageId = input.record()?;
        require(!id.is_empty(), "empty package identity")?;
        let graph_len = input.record::<u32>()? as usize;
        require(
            (role == Role::Library) == (graph_len == 0),
            "missing or unexpected link manifest",
        )?;
        let graph = input.bytes(graph_len)?;
        let key: Digest = input.record()?;
        let mut pool = Vec::new();
        manifest::unpack_blocks(&mut input, *remaining, &mut pool)?;
        *remaining -= pool.len();
        require(digest(&pool, cancel)? == key, "archive section digest")?;
        let mut data = Input::packed(&pool, cancel);
        let mut entries = Vec::new();
        let mut positions = HashMap::new();
        while !data.bytes.is_empty() {
            limit(
                entries.len() + 1,
                2 * MAX_MODULES + MAX_FUNCTIONS,
                "archive sections",
            )?;
            let len = data.record::<u32>()? as usize;
            require(len != 0, "empty archive section")?;
            let bytes = data.bytes(len)?;
            let key = digest(bytes, cancel)?;
            let ordinal = entries.len() as u32;
            require(
                positions.insert(key, ordinal).is_none(),
                "duplicate archive section",
            )?;
            entries.push(Section {
                range: pool.len() - data.bytes.len() - len..pool.len() - data.bytes.len(),
                key,
                ordinal,
                canonical: OnceLock::new(),
                verified: OnceLock::new(),
            });
        }
        Ok(Self {
            role,
            id,
            graph,
            pool,
            key,
            entries,
            positions,
        })
    }
}

pub(super) fn pool(records: &[Vec<u8>], cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    let mut out = Output::packed(cancel);
    for data in records {
        out.record(&(data.len() as u32))?;
        out.bytes(data)?;
    }
    Ok(out.bytes)
}

pub(super) fn write(
    role: Role,
    id: &PackageId,
    graph: &[u8],
    pool: &[u8],
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    let mut out = Output::new(cancel);
    out.bytes(&role.magic())?;
    out.record(id)?;
    out.record(&(graph.len() as u32))?;
    out.bytes(graph)?;
    out.bytes(&digest(pool, cancel)?)?;
    manifest::pack_blocks(pool, &mut out)?;
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_checks_the_entire_partition_before_exposing_records() {
        let cancel = CancellationToken::default();
        let id = PackageId::new("lib");
        let encode = |data: &[u8]| write(Role::Library, &id, &[], data, &cancel).unwrap();
        let parse = |data: &[u8], mut remaining| {
            Directory::parse(data, &cancel, &mut remaining).map(|dir| dir.entries.len())
        };
        let mut bytes = encode(b"\x03one\x03one");
        assert!(matches!(
            parse(&bytes, 8),
            Err(Error::Invalid("duplicate archive section"))
        ));
        assert!(matches!(parse(&bytes, 7), Err(Error::Limit(_))));
        assert!(matches!(
            parse(&encode(b"\x00"), 1),
            Err(Error::Invalid("empty archive section"))
        ));
        assert!(matches!(parse(&encode(b"\x80\x00"), 2), Err(Error::Bin(_))));
        assert!(matches!(parse(&encode(b"\x05one"), 4), Err(Error::Bin(_))));
        *bytes.last_mut().unwrap() ^= 1;
        assert!(matches!(
            parse(&bytes, 8),
            Err(Error::Invalid("archive section digest"))
        ));
    }
}
