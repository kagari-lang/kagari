//! Flat sections with checked, contiguous ranges. A section digest identifies
//! canonical local records. It never establishes installation authority.

use super::Digest;
use crate::artifact::ArtifactKind;
use crate::wire::{
    Error, MAX_FILE_BYTES,
    bounds::{limit, require},
    check_cancel,
    io::{Input, Output},
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_exec::decode_limits::{MAX_FUNCTIONS, MAX_MODULES};
use std::{collections::HashMap, sync::OnceLock};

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

/// A seal covers only the immutable, locally encoded bytes. Graph-specific
/// imports, bounds, metadata and verification are repeated for every reader.
pub(super) struct Section<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) kind: OnceLock<SectionKind>,
    ordinal: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SectionKind {
    Module,
    Function,
}

pub(super) struct Directory<'a> {
    pub(super) role: Role,
    pub(super) id: PackageId,
    pub(super) graph: &'a [u8],
    pub(super) entries: HashMap<Digest, Section<'a>>,
    next: usize,
}

impl<'a> Directory<'a> {
    pub(super) fn take(&mut self, key: &Digest) -> Result<Option<&'a [u8]>, Error> {
        let Some(section) = self.entries.remove(key) else {
            return Ok(None);
        };
        require(section.ordinal == self.next, "noncanonical archive order")?;
        self.next += 1;
        Ok(Some(section.bytes))
    }

    pub(super) fn parse(bytes: &'a [u8], cancel: &CancellationToken) -> Result<Self, Error> {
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
        let count = input.record::<u32>()? as usize;
        limit(count, MAX_MODULES + MAX_FUNCTIONS, "archive sections")?;
        let mut ranges = Vec::new();
        let mut offset = 0;
        for _ in 0..count {
            let (key, start, len): (Digest, u32, u32) = input.record()?;
            require(
                start as usize == offset && len != 0,
                "non-contiguous archive sections",
            )?;
            offset = offset
                .checked_add(len as usize)
                .ok_or(Error::Limit("archive range"))?;
            limit(offset, MAX_FILE_BYTES, "archive range")?;
            ranges.push((key, len as usize));
        }
        let mut entries = HashMap::new();
        for (ordinal, (key, len)) in ranges.into_iter().enumerate() {
            let record = input.bytes(len)?;
            require(digest(record, cancel)? == key, "archive section digest")?;
            require(
                entries
                    .insert(
                        key,
                        Section {
                            bytes: record,
                            ordinal,
                            kind: OnceLock::new(),
                        },
                    )
                    .is_none(),
                "duplicate archive section",
            )?;
        }
        if !input.bytes.is_empty() {
            return Err(Error::TrailingBytes);
        }
        Ok(Self {
            role,
            id,
            graph,
            entries,
            next: 0,
        })
    }
}

pub(super) fn write(
    role: Role,
    id: &PackageId,
    graph: &[u8],
    records: &[(Digest, Vec<u8>)],
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    let mut out = Output {
        bytes: Vec::new(),
        cancel,
    };
    out.bytes(&role.magic())?;
    out.record(id)?;
    out.record(&(graph.len() as u32))?;
    out.bytes(graph)?;
    out.record(&(records.len() as u32))?;
    let mut offset = 0usize;
    for (key, data) in records {
        out.record(&(key, offset as u32, data.len() as u32))?;
        offset = offset
            .checked_add(data.len())
            .ok_or(Error::Limit("archive bytes"))?;
        limit(offset, MAX_FILE_BYTES, "archive bytes")?;
    }
    for (_, data) in records {
        out.bytes(data)?
    }
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_checks_the_entire_partition_before_exposing_records() {
        let cancel = CancellationToken::default();
        let id = PackageId::new("lib");
        let key = digest(b"one", &cancel).unwrap();
        let record = (key, b"one".to_vec());
        let mut bytes = write(Role::Library, &id, &[], &[record.clone(), record], &cancel).unwrap();
        assert!(matches!(
            Directory::parse(&bytes, &cancel),
            Err(Error::Invalid("duplicate archive section"))
        ));

        let second_start = bytes.len() - 6 - 8;
        bytes[second_start..second_start + 4].copy_from_slice(&2u32.to_le_bytes());
        assert!(matches!(
            Directory::parse(&bytes, &cancel),
            Err(Error::Invalid("non-contiguous archive sections"))
        ));

        bytes[second_start..second_start + 4].copy_from_slice(&3u32.to_le_bytes());
        *bytes.last_mut().unwrap() ^= 1;
        assert!(matches!(
            Directory::parse(&bytes, &cancel),
            Err(Error::Invalid("archive section digest"))
        ));
    }
}
