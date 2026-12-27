//! Trace managed products under one exclusive lock. Unknown files are never
//! enumerated as deletion candidates merely because they share a directory.
use super::{
    MANIFEST, MAX_OWNER_RECORD, OWNER, Removed, TAG, check, claim, decode, digest, epoch, failure,
    manifest::{Generation, Owner},
    read, sessions, valid_digest,
};
use crate::CliError;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::MAX_ENVELOPE_BYTES;
use kagari_package::storage::{Store, directory, file, publication::Staged};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Removal {
    manifests: Vec<PathBuf>,
    exports: Vec<PathBuf>,
    sessions: Vec<PathBuf>,
    claims: Vec<PathBuf>,
    objects: BTreeSet<PathBuf>,
    pinned: BTreeSet<PathBuf>,
}

pub(super) fn remove(
    store: &Store,
    workspace: &str,
    selected: Option<&BTreeSet<String>>,
    release: bool,
    cancel: &CancellationToken,
) -> Result<Removed, CliError> {
    let _guard = store.write(cancel)?;
    let mut plan = Removal::default();
    for profile in ["release", "dev"] {
        if release && profile != "release" {
            continue;
        }
        let base = store.root().join(profile);
        if !directory(&base, false)? {
            continue;
        }
        if read(&base.join("CACHEDIR.TAG"), TAG.len())? != TAG {
            return Err(failure("unknown build profile"));
        }
        directory(&base.join("deps"), false)?;
        for scope in children(&base.join("roots"), cancel)? {
            let Some(key) = scope
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| valid_digest(name))
            else {
                continue;
            };
            if !directory(&scope, false)? {
                continue;
            }
            let owner: Owner = decode(&scope.join(OWNER), MAX_OWNER_RECORD)?;
            owner.validate(profile, key)?;
            let selected = owner.workspace == workspace
                && selected.is_none_or(|set| set.contains(&owner.family));
            plan.trace(&base, &scope, &owner, selected, cancel)?;
        }
    }
    let mut objects = Vec::new();
    for path in plan.objects.difference(&plan.pinned) {
        check(cancel)?;
        if file(path)?
            && path.file_stem().and_then(|s| s.to_str())
                == Some(&digest(&read(
                    path,
                    MAX_ENVELOPE_BYTES.min(isize::MAX as u64) as usize,
                )?))
        {
            objects.push(path.clone());
        }
    }
    // Invalidate even a writer that started when there was no predecessor.
    let next = epoch(store)?
        .checked_add(1)
        .ok_or_else(|| failure("clean epoch exhausted"))?;
    let stamp = store.root().join(".clean-epoch");
    let staged = Staged::write(&stamp, &next.to_le_bytes())?;
    check(cancel)?;
    staged.replace(&stamp)?;
    // Remove visibility before reclaiming bytes. Keep receipts until the
    // corresponding objects have either been removed or retained by a peer.
    let mut removed = Removed::default();
    for path in plan
        .manifests
        .into_iter()
        .chain(plan.sessions)
        .chain(plan.exports)
        .chain(objects)
        .chain(plan.claims)
    {
        check(cancel)?;
        let size = fs::metadata(&path).map_err(failure)?.len();
        fs::remove_file(&path)
            .map_err(|error| failure(format!("cannot remove {}: {error}", path.display())))?;
        removed.files += 1;
        removed.bytes += u128::from(size);
    }
    Ok(removed)
}

impl Removal {
    fn trace(
        &mut self,
        base: &Path,
        scope: &Path,
        owner: &Owner,
        selected: bool,
        cancel: &CancellationToken,
    ) -> Result<(), CliError> {
        let key = owner.scope()?;
        let mut names = BTreeSet::new();
        for path in children(&scope.join("claims"), cancel)? {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some((hash, "kbc" | "kapp")) = name.rsplit_once('.') else {
                continue;
            };
            if !valid_digest(hash) {
                continue;
            }
            if read(&path, 64)? != claim(&key, name).as_bytes() {
                return Err(failure("invalid product ownership claim"));
            }
            names.insert(name.to_owned());
            let object = base.join("deps").join(name);
            if selected {
                self.claims.push(path);
                self.objects.insert(object);
            } else {
                self.pinned.insert(object);
            }
        }
        let path = scope.join(MANIFEST);
        if file(&path)? {
            let generation: Generation = decode(&path, isize::MAX as usize)?;
            generation.validate(owner)?;
            for entry in generation.entries() {
                if !names.contains(entry.file()) {
                    return Err(failure("missing product ownership claim"));
                }
            }
            if selected {
                self.manifests.push(path);
            }
        }
        if selected {
            if let Some(receipt) = sessions::receipt(scope, &key)? {
                let path = scope.join(sessions::NAME);
                if file(&path)? {
                    self.sessions.push(path);
                }
                self.claims.push(receipt);
            }
            let export = owner.export(scope);
            if file(&export)? {
                let hash = digest(&read(
                    &export,
                    MAX_ENVELOPE_BYTES.min(isize::MAX as u64) as usize,
                )?);
                if names.contains(&format!("{hash}.{}", owner.kind)) {
                    self.exports.push(export);
                }
            }
        }
        Ok(())
    }
}

fn children(path: &Path, cancel: &CancellationToken) -> Result<Vec<PathBuf>, CliError> {
    let mut entries = Vec::new();
    if directory(path, false)? {
        for entry in fs::read_dir(path).map_err(failure)? {
            check(cancel)?;
            entries.push(entry.map_err(failure)?.path());
        }
    }
    Ok(entries)
}
