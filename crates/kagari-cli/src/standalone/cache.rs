//! The cache owns one atomic file per exact standalone request. A hit can
//! reproduce explicit outputs but never supplies a checked SDK context.
use super::{Compiler, Emit};
use crate::{
    CliError, current_dir, embedding_error,
    publication::Staged,
    storage::{Store, directory, file},
    toolchain::Toolchain,
};
use blake3::{Hash, Hasher};
use kagari::error::EmbeddingError;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact},
    wire::MAX_FILE_BYTES,
};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    str,
};

// Each slot has a fixed meaning in key order. Lengths precede the bytes.
// A final digest binds this payload to its exact input key. Larger MIR
// listings remain valid explicit outputs and are simply not cached.
const MAX_CACHE: usize = 2 * MAX_FILE_BYTES + 2 * 8 + 32;

pub(super) struct Cache {
    store: Store,
    key: Hash,
    slots: Vec<Emit>,
    kind: ArtifactKind,
}

impl Cache {
    pub(super) fn open(
        dir: &Path,
        compiler: &Compiler,
        input: &str,
        paths: &BTreeMap<Emit, PathBuf>,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        let toolchain = Toolchain::capture(cancel)?;
        let mut hash = toolchain.key(
            "kagari standalone output v1",
            input,
            compiler.script,
            compiler.kind,
            !compiler.single_file && !compiler.strip_debug,
            cancel,
        );
        let slots: Vec<_> = paths
            .keys()
            .copied()
            .filter(|kind| *kind != Emit::DepInfo)
            .collect();
        for slot in &slots {
            hash.update(slot.extension().as_bytes());
        }
        let store = Store::open(&current_dir()?.join(dir), true)?
            .ok_or_else(|| CliError::message(1, "missing standalone cache"))?;
        Ok(Self {
            store,
            key: hash.finalize(),
            slots,
            kind: compiler.kind,
        })
    }

    fn path(&self, create: bool) -> Result<PathBuf, CliError> {
        let base = self.store.root().join("standalone");
        directory(&base, create)?;
        Ok(base.join(format!("{}.cache", self.key)))
    }

    pub(super) fn load(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<BTreeMap<Emit, Vec<u8>>>, CliError> {
        let mut bytes = Vec::new();
        {
            let _guard = self.store.read(cancel)?;
            let path = self.path(false)?;
            if !file(&path)? {
                return Ok(None);
            }
            if File::open(&path)
                .and_then(|file| file.take(MAX_CACHE as u64 + 1).read_to_end(&mut bytes))
                .is_err()
                || bytes.len() > MAX_CACHE
            {
                return Ok(None);
            }
        }
        let products = self.decode(&bytes, cancel);
        cancel
            .check()
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        Ok(products)
    }

    fn digest(&self, bytes: &[u8]) -> Hash {
        let mut hash = Hasher::new();
        hash.update(self.key.as_bytes());
        hash.update(bytes);
        hash.finalize()
    }

    fn decode(&self, bytes: &[u8], cancel: &CancellationToken) -> Option<BTreeMap<Emit, Vec<u8>>> {
        let (mut body, seal) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
        if self.digest(body).as_bytes() != seal {
            return None;
        }
        let mut products = BTreeMap::new();
        for &slot in &self.slots {
            let (size, rest) = body.split_at_checked(8)?;
            let length = usize::try_from(u64::from_le_bytes(size.try_into().ok()?)).ok()?;
            if length > MAX_FILE_BYTES {
                return None;
            }
            let (data, rest) = rest.split_at_checked(length)?;
            match slot {
                Emit::Mir => {
                    str::from_utf8(data).ok()?;
                }
                Emit::Kbc | Emit::Kapp => {
                    let artifact = CompactArtifact::from_bytes(data, cancel).ok()?;
                    if artifact.kind() != self.kind {
                        return None;
                    }
                }
                Emit::DepInfo => return None,
            }
            products.insert(slot, data.to_owned());
            body = rest;
        }
        body.is_empty().then_some(products)
    }

    pub(super) fn publish(
        &self,
        products: &BTreeMap<Emit, Vec<u8>>,
        cancel: &CancellationToken,
    ) -> Result<(), CliError> {
        let mut bytes = Vec::new();
        for slot in &self.slots {
            let data = &products[slot];
            if data.len() > MAX_FILE_BYTES {
                return Ok(());
            }
            bytes.extend_from_slice(&(data.len() as u64).to_le_bytes());
            bytes.extend_from_slice(data);
        }
        bytes.extend_from_slice(self.digest(&bytes).as_bytes());
        let _guard = self.store.write(cancel)?;
        let path = self.path(true)?;
        file(&path)?;
        let staged = Staged::write(&path, &bytes)?;
        cancel
            .check()
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        staged.replace(&path)
    }
}
