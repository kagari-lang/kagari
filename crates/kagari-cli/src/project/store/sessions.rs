//! Optional query hints inside a validated package scope. Each frame carries a
//! generation digest, its own checksum and a bounded opaque compiler payload.
//! A claim independent of the bytes permits repair even after truncation.

use super::{
    OWNER, Owner, Sessions, TAG, Target, Ticket, check, check_owner, claim, epoch, failure,
    install, json, read,
};
use crate::{
    CliError,
    delivery::Delivery,
    publication::Staged,
    storage::{directory, file},
};
use blake3::{Hash, Hasher, hash};
use kagari::CompileResult;
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_package::snapshot::ProgramInputs;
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
    pub(in crate::project) const OUTPUT_LIMIT: usize = LIMIT - 32;

    pub(in crate::project) fn previous_output(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<(Vec<u8>, Delivery)>, CliError> {
        let Some(previous) = &self.predecessor else {
            return Ok(None);
        };
        let _guard = self.target.store.read(cancel)?;
        self.require_current()?;
        let scope = self.owner.scope()?;
        if receipt(&self.dir, &scope)?.is_none() {
            return Ok(None);
        }
        let mut found = None;
        let mut budget = LIMIT;
        visit(&self.dir, &scope, &mut budget, cancel, |_, mut bytes| {
            let Some(pos) = bytes.len().checked_sub(32) else {
                return false;
            };
            if Hash::from_hex(previous).is_ok_and(|id| id.as_bytes() == &bytes[pos..]) {
                bytes.truncate(pos);
                found = Some(bytes);
            }
            false
        })?;
        if let Some(bytes) = found
            && let Ok(Some((_, delivery))) = self.acquire(None, cancel)
        {
            return Ok(Some((bytes, delivery)));
        }
        check(cancel)?;
        Ok(None)
    }

    pub(super) fn sessions(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Sessions<Vec<Vec<u8>>>, CliError> {
        let _guard = self.target.store.read(cancel)?;
        self.require_current()?;
        self.target
            .read_sessions(self.inputs, &mut self.suppliers, cancel)
    }
}

impl Target {
    /// Checks own no delivery. Share only validated histories and the clean
    /// epoch with builds. Merge with the latest history under the writer lock.
    pub(crate) fn check(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
        analyze: impl FnOnce(Sessions<Vec<Vec<u8>>>) -> CompileResult<Sessions<Vec<u8>>>,
    ) -> Result<CompileResult<()>, CliError> {
        let mut suppliers = Sessions::new();
        let (before, previous) = {
            let _guard = self.store.read(cancel)?;
            (
                epoch(&self.store)?,
                self.read_sessions(inputs, &mut suppliers, cancel)?,
            )
        };
        let frames = match analyze(previous) {
            Ok(frames) => frames,
            Err(error) => return Ok(Err(error)),
        };
        if frames.is_empty() {
            return Ok(Ok(()));
        }
        let _guard = self.store.write(cancel)?;
        check(cancel)?;
        if epoch(&self.store)? != before {
            return Ok(Ok(()));
        }
        let profile = self.profile_dir();
        directory(&profile, true)?;
        install(&profile.join("CACHEDIR.TAG"), TAG)?;
        let staged = self.stage_sessions(&suppliers, frames, cancel)?;
        check(cancel)?;
        for (path, file) in staged {
            file.replace(&path)?;
        }
        Ok(Ok(()))
    }

    fn read_sessions(
        &self,
        inputs: &ProgramInputs,
        suppliers: &mut Sessions<Owner>,
        cancel: &CancellationToken,
    ) -> Result<Sessions<Vec<Vec<u8>>>, CliError> {
        let _stage = observe::span("session.read");
        for selection in inputs.packages().keys() {
            check(cancel)?;
            let owner = Owner::new(&self.workspace, self.profile, selection, "queries");
            suppliers.insert(selection.family.package_id(), owner);
        }
        let mut remaining = READ_BUDGET;
        let mut histories = Sessions::default();
        // Give the requested root first use of the shared read budget.
        let root = inputs.root().family.package_id();
        for (id, owner) in suppliers
            .get_key_value(&root)
            .into_iter()
            .chain(suppliers.iter().filter(|(id, _)| *id != &root))
        {
            check(cancel)?;
            let scope = owner.scope()?;
            let dir = self.profile_dir().join("roots").join(&scope);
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
        suppliers: &Sessions<Owner>,
        frames: Sessions<Vec<u8>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<(PathBuf, Staged)>, CliError> {
        let mut pending = Vec::new();
        for (id, bytes) in frames {
            check(cancel)?;
            let owner = &suppliers[&id];
            let scope = owner.scope()?;
            let dir = self.profile_dir().join("roots").join(&scope);
            if directory(&dir, false)? {
                check_owner(&dir, owner)?;
            } else {
                directory(&dir, true)?;
                install(&dir.join(OWNER), &json(owner)?)?;
            }
            directory(&dir.join("claims"), true)?;
            if let Some(file) = stage(&dir, &scope, bytes, true, cancel)? {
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
pub(super) fn stage(
    dir: &Path,
    scope: &str,
    blob: Vec<u8>,
    retain_previous: bool,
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
    if retain_previous {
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
    }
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
