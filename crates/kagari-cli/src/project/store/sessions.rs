//! Optional query hints inside a validated package scope. Each frame carries a
//! generation digest, its own checksum and a bounded opaque compiler payload.
//! A claim independent of the bytes permits repair even after truncation.

use super::{
    OWNER, Owner, Sessions, Ticket, check, check_owner, claim, failure, install, json, read,
};
use crate::{
    CliError,
    publication::Staged,
    storage::{directory, file},
};
use blake3::{Hash, Hasher, hash};
use kagari_base::{cancellation::CancellationToken, observe};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) const NAME: &str = "sessions.bin";
const LIMIT: usize = 16 * 1024 * 1024;
const READ_BUDGET: usize = 64 * 1024 * 1024;
const HEADER: usize = 4 + 32 + 32;
const COUNT: usize = 2;

impl Ticket<'_> {
    pub(super) fn sessions(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Sessions<Vec<Vec<u8>>>, CliError> {
        let _stage = observe::span("session.read");
        // A selected root can also supply a later application. Use the same
        // package scope for both roles, and only prepare it on delivery misses.
        for selection in self.inputs.packages().keys() {
            check(cancel)?;
            let owner = Owner::queries(
                &self.target.workspace,
                self.target.profile,
                selection,
                self.kind,
            );
            self.suppliers.insert(selection.family.package_id(), owner);
        }
        let _guard = self.target.store.read(cancel)?;
        self.require_current()?;
        let mut remaining = READ_BUDGET;
        let mut histories = Sessions::default();
        for (id, owner) in &self.suppliers {
            check(cancel)?;
            let scope = owner.scope()?;
            let dir = self.target.profile_dir().join("roots").join(&scope);
            let mut previous = Vec::new();
            if directory(&dir, false)? {
                check_owner(&dir, owner)?;
                if remaining > 0 && receipt(&dir, &scope)?.is_some() {
                    visit(&dir, &scope, &mut remaining, cancel, |_, bytes| {
                        observe::count("session.read_bytes", bytes.len());
                        previous.push(bytes);
                        true
                    })?;
                }
            }
            histories.insert(id.clone(), previous);
        }
        Ok(histories)
    }

    // Called under the same exclusive lock and clean epoch as the delivery.
    // A supplier history advances with its own records, never a caller edit.
    pub(super) fn stage_sessions(
        &self,
        frames: Sessions<Vec<u8>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<(PathBuf, Staged)>, CliError> {
        let mut pending = Vec::new();
        for (id, bytes) in frames {
            check(cancel)?;
            let owner = &self.suppliers[&id];
            let scope = owner.scope()?;
            let dir = self.target.profile_dir().join("roots").join(&scope);
            if directory(&dir, false)? {
                check_owner(&dir, owner)?;
            } else {
                directory(&dir, true)?;
                install(&dir.join(OWNER), &json(owner)?)?;
            }
            directory(&dir.join("claims"), true)?;
            if let Some(file) = stage(&dir, &scope, bytes, cancel)? {
                pending.push((dir.join(NAME), file));
            }
        }
        Ok(pending)
    }
}

pub(super) fn receipt(dir: &Path, scope: &str) -> Result<Option<PathBuf>, CliError> {
    let claims = dir.join("claims");
    let path = claims.join(NAME);
    if !directory(&claims, false)? || !file(&path)? {
        return Ok(None);
    }
    if read(&path, 64)? != claim(scope, NAME).as_bytes() {
        return Err(failure("invalid query session ownership claim"));
    }
    Ok(Some(path))
}

fn checksum(
    scope: &str,
    generation: &[u8],
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<Hash, CliError> {
    let mut hash = Hasher::new_derive_key("kagari managed query session");
    hash.update(scope.as_bytes()).update(generation);
    for chunk in bytes.chunks(64 * 1024) {
        check(cancel)?;
        hash.update(chunk);
    }
    Ok(hash.finalize())
}

/// Visit newest first. A broken payload cannot invalidate another complete
/// frame. A broken length or truncated tail ends the usable prefix.
fn visit(
    dir: &Path,
    scope: &str,
    budget: &mut usize,
    cancel: &CancellationToken,
    mut accept: impl FnMut(&[u8; HEADER], Vec<u8>) -> bool,
) -> Result<(), CliError> {
    let path = dir.join(NAME);
    if !file(&path)? {
        return Ok(());
    }
    let Ok(mut input) = File::open(path) else {
        return Ok(());
    };
    let mut remaining = input.metadata().map_err(failure)?.len();
    if remaining > (COUNT * (HEADER + LIMIT)) as u64 {
        return Ok(());
    }
    for _ in 0..COUNT {
        check(cancel)?;
        let mut header = [0; HEADER];
        if input.read_exact(&mut header).is_err() {
            break;
        }
        let len = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        if len > LIMIT || len > *budget || (HEADER + len) as u64 > remaining {
            break;
        }
        remaining -= (HEADER + len) as u64;
        *budget -= len;
        let mut bytes = vec![0; len];
        for chunk in bytes.chunks_mut(64 * 1024) {
            check(cancel)?;
            if input.read_exact(chunk).is_err() {
                return Ok(());
            }
        }
        if checksum(scope, &header[4..36], &bytes, cancel)?.as_bytes() == &header[36..]
            && !accept(&header, bytes)
        {
            break;
        }
    }
    Ok(())
}

/// Read the first distinct predecessor under the writer lock. A concurrent
/// repair can refresh its session without changing the manifest revision.
fn stage(
    dir: &Path,
    scope: &str,
    blob: Vec<u8>,
    cancel: &CancellationToken,
) -> Result<Option<Staged>, CliError> {
    let _stage = observe::span("session.stage");
    if blob.len() > LIMIT {
        return Ok(None);
    }
    let path = dir.join(NAME);
    if receipt(dir, scope)?.is_none() {
        if file(&path)? {
            // Never adopt a caller's file under the reserved name.
            return Ok(None);
        }
        install(
            &dir.join("claims").join(NAME),
            claim(scope, NAME).as_bytes(),
        )?;
    }
    let generation = hash(&blob);
    let seal = checksum(scope, generation.as_bytes(), &blob, cancel)?;
    let mut first = [0; HEADER];
    first[..4].copy_from_slice(&(blob.len() as u32).to_le_bytes());
    first[4..36].copy_from_slice(generation.as_bytes());
    first[36..].copy_from_slice(seal.as_bytes());
    let mut prior = None;
    let mut unchanged = false;
    let mut budget = COUNT * LIMIT;
    visit(dir, scope, &mut budget, cancel, |header, previous| {
        observe::count("session.reread_bytes", previous.len());
        if &header[4..36] == generation.as_bytes() {
            unchanged = previous == blob;
            return !unchanged;
        }
        prior = Some((*header, previous));
        false
    })?;
    check(cancel)?;
    if unchanged {
        return Ok(None);
    }
    observe::count(
        "session.write_bytes",
        blob.len() + HEADER + prior.as_ref().map_or(0, |(_, bytes)| bytes.len() + HEADER),
    );
    let staged = match prior {
        Some((header, previous)) => {
            Staged::write_parts(&path, &[&first, &blob, &header, &previous])
        }
        None => Staged::write_parts(&path, &[&first, &blob]),
    };
    staged.map(Some)
}
