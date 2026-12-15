//! One atomic cache file per exact standalone request. A hit reproduces
//! explicit outputs without creating a checked SDK context. Paths and
//! dep-info are derived from the current request, never from cached bytes.
use super::{Compiler, Emit, Kind, Products};
use crate::{
    CliError, contracts, current_dir,
    delivery::Delivery,
    embedding_error,
    publication::Staged,
    storage::{Store, directory, file},
    toolchain::Toolchain,
};
use blake3::{Hash, Hasher};
use kagari::{engine::source::units::LibraryUnit, error::EmbeddingError};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::MAX_DEPENDENCIES, wire::MAX_FILE_BYTES};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    str,
};

// Either a complete library or an executable graph and optional MIR.
// Each frame has an eight-byte length. The KBC slot also carries a count.
const LIBRARY: usize = LibraryUnit::MAX_METADATA_BYTES + LibraryUnit::MAX_IMPLEMENTATION_BYTES + 16;
const EXECUTABLE: usize = 2 * MAX_FILE_BYTES + (MAX_DEPENDENCIES + 3) * 8;
const MAX_CACHE: usize = 32
    + if LIBRARY > EXECUTABLE {
        LIBRARY
    } else {
        EXECUTABLE
    };

pub(super) struct Cache<'a> {
    store: Store,
    key: Hash,
    paths: &'a BTreeMap<Emit, PathBuf>,
    kind: Kind,
}

impl<'a> Cache<'a> {
    pub(super) fn open(
        dir: &Path,
        compiler: &Compiler,
        input: &str,
        paths: &'a BTreeMap<Emit, PathBuf>,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        let toolchain = Toolchain::capture(cancel)?;
        let primary = compiler.kind.primary();
        let mut hash = toolchain.key(
            "kagari standalone output v1",
            input,
            compiler.script,
            primary.label(),
            primary != Emit::Unit
                && paths.contains_key(&primary)
                && !compiler.single_file
                && !compiler.strip_debug,
            cancel,
        );
        for slot in slots(paths) {
            hash.update(slot.label().as_bytes());
        }
        let store = Store::open(&current_dir()?.join(dir), true)?
            .ok_or_else(|| CliError::message(1, "missing standalone cache"))?;
        Ok(Self {
            store,
            key: hash.finalize(),
            paths,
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
        names: &BTreeMap<String, String>,
        cancel: &CancellationToken,
    ) -> Result<Option<Products>, CliError> {
        let bytes = {
            let _guard = self.store.read(cancel)?;
            let path = self.path(false)?;
            if !file(&path)? {
                return Ok(None);
            }
            contracts::read(&path, MAX_CACHE, cancel).ok()
        };
        let products = bytes
            .as_deref()
            .and_then(|bytes| self.decode(bytes, names, cancel));
        check(cancel)?;
        Ok(products)
    }

    fn digest(&self, bytes: &[u8], cancel: &CancellationToken) -> Result<Hash, CliError> {
        let mut hash = Hasher::new();
        hash.update(self.key.as_bytes());
        for chunk in bytes.chunks(64 * 1024) {
            check(cancel)?;
            hash.update(chunk);
        }
        Ok(hash.finalize())
    }

    fn decode(
        &self,
        bytes: &[u8],
        names: &BTreeMap<String, String>,
        cancel: &CancellationToken,
    ) -> Option<Products> {
        let (mut body, seal) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
        if self.digest(body, cancel).ok()?.as_bytes() != seal {
            return None;
        }
        let mut products = Products::default();
        for slot in slots(self.paths) {
            cancel.check().ok()?;
            match slot {
                Emit::Unit => {
                    let metadata = frame(&mut body, LibraryUnit::MAX_METADATA_BYTES)?;
                    let implementation = frame(&mut body, LibraryUnit::MAX_IMPLEMENTATION_BYTES)?;
                    let unit = LibraryUnit::from_bytes(metadata, implementation, cancel).ok()?;
                    products = Products::library(self.paths, unit);
                }
                Emit::Mir => {
                    let data = frame(&mut body, MAX_FILE_BYTES)?;
                    str::from_utf8(data).ok()?;
                    products.files.insert(slot, data.to_vec());
                }
                Emit::Kbc | Emit::Kapp => {
                    let root = frame(&mut body, MAX_FILE_BYTES)?;
                    let mut dependencies = Vec::new();
                    if slot == Emit::Kbc {
                        let count = length(&mut body)?;
                        if count > MAX_DEPENDENCIES || count > names.len() {
                            return None;
                        }
                        let mut remaining = MAX_FILE_BYTES - root.len();
                        for _ in 0..count {
                            let dependency = frame(&mut body, remaining)?;
                            remaining -= dependency.len();
                            dependencies.push(dependency);
                        }
                    }
                    let delivery = Delivery::replay(
                        root,
                        &dependencies,
                        self.kind.artifact()?,
                        names,
                        cancel,
                    )?;
                    products.add_delivery(slot, &self.paths[&slot], delivery);
                }
                Emit::Metadata | Emit::DepInfo => return None,
            }
        }
        products.reused = true;
        body.is_empty().then_some(products)
    }

    pub(super) fn publish(
        &self,
        products: &Products,
        cancel: &CancellationToken,
    ) -> Result<(), CliError> {
        let mut bytes = Vec::new();
        for slot in slots(self.paths) {
            check(cancel)?;
            let data = &products.files[&slot];
            if slot == Emit::Mir && data.len() > MAX_FILE_BYTES {
                return Ok(());
            }
            append(&mut bytes, data);
            if slot == Emit::Kbc {
                bytes.extend_from_slice(&(products.companions().len() as u64).to_le_bytes());
            }
            if matches!(slot, Emit::Unit | Emit::Kbc) {
                for companion in products.companions() {
                    check(cancel)?;
                    append(&mut bytes, companion);
                }
            }
        }
        bytes.extend_from_slice(self.digest(&bytes, cancel)?.as_bytes());
        let _guard = self.store.write(cancel)?;
        let path = self.path(true)?;
        file(&path)?;
        let staged = Staged::write(&path, &bytes)?;
        check(cancel)?;
        staged.replace(&path)
    }
}

fn slots(paths: &BTreeMap<Emit, PathBuf>) -> impl Iterator<Item = Emit> {
    paths.keys().copied().filter(|slot| slot.cacheable())
}

fn append(output: &mut Vec<u8>, data: &[u8]) {
    output.extend_from_slice(&(data.len() as u64).to_le_bytes());
    output.extend_from_slice(data);
}

fn length(input: &mut &[u8]) -> Option<usize> {
    let (size, rest) = input.split_first_chunk::<8>()?;
    *input = rest;
    usize::try_from(u64::from_le_bytes(*size)).ok()
}

fn frame<'a>(input: &mut &'a [u8], limit: usize) -> Option<&'a [u8]> {
    let size = length(input)?;
    if size > limit {
        return None;
    }
    let (data, rest) = input.split_at_checked(size)?;
    *input = rest;
    Some(data)
}

fn check(cancel: &CancellationToken) -> Result<(), CliError> {
    cancel
        .check()
        .map_err(|_| embedding_error(EmbeddingError::Cancelled))
}
