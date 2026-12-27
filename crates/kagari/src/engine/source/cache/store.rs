//! One atomically replaced delivery per SDK package scope. A separate ownership
//! marker allows repairing truncated bytes without adopting a caller's file.

use crate::{Error, Result as SdkResult};
use blake3::{Hash, Hasher};
use kagari_base::cancellation::CancellationToken;
use kagari_package::storage::{Error as StoreError, Store, directory, file, publication::Staged};
use std::{
    fs::File,
    io::{self, ErrorKind, Read},
    path::{Path, PathBuf},
};

const DELIVERY: &str = "delivery.bin";
const OWNER: &str = "owner";

type Delivery = ([u8; 32], Vec<u8>);

pub(super) struct Ticket {
    store: Store,
    directory: PathBuf,
    scope: [u8; 32],
    predecessor: Option<Hash>,
    pub(super) previous: Option<Delivery>,
}

impl Ticket {
    pub(super) fn open(
        root: &Path,
        scope: [u8; 32],
        cancel: &CancellationToken,
    ) -> SdkResult<Option<Self>> {
        cancel.check()?;
        optional(|| {
            let store = Store::open(root, true)?.expect("create requested");
            let directory = store
                .root()
                .join("sdk")
                .join(Hash::from_bytes(scope).to_hex().as_str());
            let _reader = store.try_read(cancel)?;
            let mut ticket = Self {
                store,
                directory,
                scope,
                predecessor: None,
                previous: None,
            };
            if let Some((seal, mut input)) = ticket.current(false)? {
                ticket.predecessor = Some(seal);
                ticket.previous = ticket.read(seal, &mut input, cancel)?;
            }
            Ok(ticket)
        })
    }

    fn read(
        &self,
        seal: Hash,
        input: &mut File,
        cancel: &CancellationToken,
    ) -> Result<Option<Delivery>, StoreError> {
        let mut identity = [0; 32];
        let path = self.directory.join(DELIVERY);
        if !read_header(input, &path, &mut identity)? {
            return Ok(None);
        }
        let mut checksum = self.checksum(&identity);
        let mut data = Vec::new();
        let mut chunk = [0; 16 * 1024];
        loop {
            check(cancel)?;
            let len = input
                .read(&mut chunk)
                .map_err(|error| access(&path, error))?;
            if len == 0 {
                break;
            }
            if data.try_reserve(len).is_err() {
                return Ok(None);
            }
            data.extend_from_slice(&chunk[..len]);
            checksum.update(&chunk[..len]);
        }
        Ok((checksum.finalize() == seal).then_some((identity, data)))
    }

    fn checksum(&self, identity: &[u8; 32]) -> Hasher {
        let mut checksum = Hasher::new();
        checksum.update(&self.scope);
        checksum.update(identity);
        checksum
    }

    /// The writer must still see the same committed generation under the
    /// exclusive lock. Stale candidates remain usable by their own callers.
    pub(super) fn publish(
        self,
        identity: [u8; 32],
        parts: &[&[u8]],
        cancel: &CancellationToken,
    ) -> SdkResult<()> {
        optional(|| {
            let mut checksum = self.checksum(&identity);
            for chunk in parts.iter().flat_map(|part| part.chunks(64 * 1024)) {
                check(cancel)?;
                checksum.update(chunk);
            }
            let seal = checksum.finalize();
            let mut frames: Vec<&[u8]> = Vec::new();
            if frames
                .try_reserve_exact(parts.len().saturating_add(2))
                .is_err()
            {
                return Ok(());
            }
            frames.push(seal.as_bytes());
            frames.push(&identity);
            frames.extend_from_slice(parts);
            let _writer = self.store.try_write(cancel)?;
            let observed = self.current(true)?.map(|(seal, _)| seal);
            if self.predecessor == observed {
                let path = self.directory.join(DELIVERY);
                let staged = Staged::write_parts(&path, &frames, cancel)?;
                check(cancel)?;
                staged.replace(&path)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    // Only the lock holder may validate or claim this directory. Separate
    // the marker from the checksum so corrupted generations are replaceable.
    fn current(&self, create: bool) -> Result<Option<(Hash, File)>, StoreError> {
        if !directory(&self.directory, create)? {
            return Ok(None);
        }
        let path = self.directory.join(DELIVERY);
        let exists = file(&path)?;
        let owner = self.directory.join(OWNER);
        if file(&owner)? {
            let mut input = File::open(&owner).map_err(|error| access(&owner, error))?;
            let mut scope = [0; 32];
            if input
                .metadata()
                .map_err(|error| access(&owner, error))?
                .len()
                != 32
                || !read_header(&mut input, &owner, &mut scope)?
                || scope != self.scope
            {
                return Err(StoreError::Invalid {
                    path: owner,
                    message: "SDK cache owner mismatch",
                });
            }
        } else if exists {
            return Err(StoreError::Invalid {
                path,
                message: "unowned SDK cache delivery",
            });
        } else if create {
            Staged::write(&owner, &self.scope)?.replace(&owner)?;
        }
        if !exists {
            return Ok(None);
        }
        let mut input = File::open(&path).map_err(|error| access(&path, error))?;
        let mut seal = [0; 32];
        if !read_header(&mut input, &path, &mut seal)? {
            return Ok(None);
        }
        Ok(Some((Hash::from_bytes(seal), input)))
    }
}

fn read_header(input: &mut File, path: &Path, buffer: &mut [u8; 32]) -> Result<bool, StoreError> {
    match input.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(access(path, error)),
    }
}

fn access(path: &Path, source: io::Error) -> StoreError {
    StoreError::Access {
        path: path.to_owned(),
        source,
    }
}

fn check(cancel: &CancellationToken) -> Result<(), StoreError> {
    cancel.check().map_err(|_| StoreError::Cancelled)
}

fn optional<T>(operation: impl FnOnce() -> Result<T, StoreError>) -> SdkResult<Option<T>> {
    match operation() {
        Ok(value) => Ok(Some(value)),
        Err(error @ StoreError::Invalid { .. }) => Err(Error::Configuration(error.to_string())),
        Err(StoreError::Cancelled) => Err(Error::Cancelled),
        Err(StoreError::Busy | StoreError::Access { .. } | StoreError::Write { .. }) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process};

    #[test]
    fn only_the_current_owned_delivery_can_be_replaced() -> SdkResult<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target")
            .join(format!("sdk-store-{}-{}", process::id(), fastrand::u64(..)));
        let cancel = CancellationToken::default();
        let open = || Ticket::open(&root, [1; 32], &cancel).map(Option::unwrap);
        let stale = open()?;
        let first = open()?;
        let path = first.directory.join(DELIVERY);
        let owner = first.directory.join(OWNER);
        first.publish([2; 32], &[b"one", b"two"], &cancel)?;
        stale.publish([3; 32], &[b"late"], &cancel)?;
        let good = open()?;
        assert_eq!(good.previous, Some(([2; 32], b"onetwo".to_vec())));

        let busy = good.store.write(&cancel).unwrap();
        assert!(Ticket::open(&root, [1; 32], &cancel)?.is_none());
        drop(busy);
        let stopped = CancellationToken::default();
        stopped.cancel();
        assert!(matches!(
            good.publish([4; 32], &[b"new"], &stopped),
            Err(Error::Cancelled)
        ));
        assert_eq!(open()?.previous, Some(([2; 32], b"onetwo".to_vec())));

        let mut damaged = fs::read(&path)?;
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(&path, damaged)?;
        let repair = open()?;
        assert!(repair.previous.is_none());
        repair.publish([2; 32], &[b"fixed"], &cancel)?;
        assert_eq!(open()?.previous, Some(([2; 32], b"fixed".to_vec())));

        let candidate = open()?;
        fs::remove_file(owner)?;
        let original = fs::read(&path)?;
        assert!(matches!(
            candidate.publish([5; 32], &[b"unowned"], &cancel),
            Err(Error::Configuration(_))
        ));
        assert_eq!(fs::read(path)?, original);
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
