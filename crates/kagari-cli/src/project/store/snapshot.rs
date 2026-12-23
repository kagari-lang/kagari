//! Acquire the complete set under shared protection, verify outside the
//! lock, then compare the predecessor again before refreshing exports.
use super::{
    MANIFEST, Published, Ticket, check, claim, decode, digest, epoch, failure,
    manifest::{Entry, Generation},
    read, revision_checked,
};
use crate::{CliError, delivery::Delivery, storage::directory};
use kagari_base::{cancellation::CancellationToken, observe};
use std::path::Path;

impl Ticket<'_> {
    pub(super) fn restore(
        &self,
        input: &str,
        output: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Option<Published>, CliError> {
        let _stage = observe::span("cache.validate");
        if self.predecessor.is_none() {
            return Ok(None);
        }
        let store = &self.target.store;
        let (generation, delivery) = {
            let _guard = store.read(cancel)?;
            self.require_current()?;
            // A broken delivery conveys no authority to skip compilation.
            let Ok(Some(pair)) = self.acquire(Some(input), cancel) else {
                check(cancel)?;
                return Ok(None);
            };
            pair
        };
        if delivery.verify(self.kind, None, self.jobs, cancel).is_err() {
            check(cancel)?;
            return Ok(None);
        }
        let _guard = store.write(cancel)?;
        self.require_current()?;
        check(cancel)?;
        let mut result = self.export(&generation, &delivery.root, output, cancel);
        result.reused = true;
        Ok(Some(result))
    }

    pub(super) fn require_current(&self) -> Result<(), CliError> {
        if epoch(&self.target.store)? != self.epoch
            || revision_checked(&self.dir, &self.owner)? != self.predecessor
        {
            return Err(failure(
                "stale build, generation changed during acquisition",
            ));
        }
        Ok(())
    }

    pub(super) fn acquire(
        &self,
        input: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<(Generation, Delivery)>, CliError> {
        let generation: Generation = decode(&self.dir.join(MANIFEST), isize::MAX as usize)?;
        generation.validate(&self.owner)?;
        if input.is_some_and(|id| generation.input != id) {
            return Ok(None);
        }
        let objects = self.target.profile_dir().join("deps");
        let claims = self.dir.join("claims");
        if !directory(&objects, false)? || !directory(&claims, false)? {
            return Ok(None);
        }
        let load = |entry: &Entry| {
            check(cancel)?;
            let name = entry.file();
            let bytes = read(&objects.join(name), entry.length)?;
            if bytes.len() != entry.length
                || digest(&bytes) != entry.digest
                || read(&claims.join(name), 64)? != claim(&generation.scope, name).as_bytes()
            {
                return Err(failure("invalid managed delivery"));
            }
            Ok(bytes)
        };
        let root = load(&generation.root)?;
        let mut dependencies = Vec::new();
        for entry in &generation.dependencies {
            dependencies.push((entry.name.clone(), load(entry)?));
        }
        Ok(Some((generation, Delivery { root, dependencies })))
    }
}
