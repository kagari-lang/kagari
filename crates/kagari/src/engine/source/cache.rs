//! Disk reuse for one source-backed package request. The store never owns
//! an installation, compilation authority or live actor state.

mod identity;
mod store;

use super::{SourceSession, driver::incremental::QueryInputs};
use crate::{Result, engine::packages::PackageBuildInput};
use identity::Identity;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, PackageBytes, verify_executable},
    verify::VerifiedCompactProgram,
};
use kagari_sema::db::persistence::BodySession;
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    env,
    path::{Path, PathBuf},
};
use store::Ticket;

#[derive(Clone, Default)]
pub(in crate::engine) enum Policy {
    #[default]
    Disabled,
    Workspace,
    Directory(PathBuf),
}

impl Policy {
    pub(in crate::engine) fn resolve(self) -> Result<Self> {
        match self {
            // The store validates every component before resolving '..'.
            Self::Directory(dir) if dir.is_relative() => {
                Ok(Self::Directory(env::current_dir()?.join(dir)))
            }
            other => Ok(other),
        }
    }
}

pub(crate) struct Request {
    ticket: Ticket,
    identity: Identity,
    generation: Vec<u8>,
}

impl Request {
    pub(super) fn open(
        policy: &Policy,
        overflow: OverflowPolicy,
        directory: &Path,
        session: &SourceSession,
        inputs: &PackageBuildInput,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>> {
        let root = match policy {
            Policy::Disabled => return Ok(None),
            Policy::Workspace => &directory.join("target/kagari"),
            Policy::Directory(root) => root,
        };
        let identity = Identity::capture(session, inputs, overflow, cancel)?;
        Ok(
            Ticket::open(root, identity.scope, identity.exact, cancel)?.map(|ticket| Self {
                ticket,
                identity,
                generation: Vec::new(),
            }),
        )
    }

    pub(super) fn queries(
        &self,
        session: &SourceSession,
        inputs: &PackageBuildInput,
        cancel: &CancellationToken,
    ) -> Result<BodySession> {
        let queries = QueryInputs {
            toolchain: self.identity.toolchain,
            previous: self.ticket.history.as_slice().into(),
            suppliers: Default::default(),
        }
        .start(session, inputs.sources(), cancel)?;
        Ok(queries)
    }

    pub(super) fn record(
        &mut self,
        queries: BodySession,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.generation = queries.encode(cancel)?.root;
        Ok(())
    }

    pub(super) fn load(&mut self, cancel: &CancellationToken) -> Option<VerifiedCompactProgram> {
        let bytes = self.ticket.previous.take()?;
        let mut packages = Vec::new();
        let mut input = bytes.as_slice();
        while !input.is_empty() {
            cancel.check().ok()?;
            let (length, rest) = input.split_first_chunk::<8>()?;
            let (file, tail) =
                rest.split_at_checked(usize::try_from(u64::from_le_bytes(*length)).ok()?)?;
            packages.try_reserve(1).ok()?;
            packages.push(file);
            input = tail;
        }
        let (root, deps) = packages.split_first()?;
        verify_executable(root, deps, cancel).ok()
    }

    pub(super) fn needs_refresh(&self) -> bool {
        self.ticket.previous.is_none()
    }

    pub(super) fn refresh(
        self,
        artifact: &CompactArtifact,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if let Some(files) = exact_packages(artifact, cancel) {
            Pending {
                request: self,
                files,
            }
            .publish(cancel)?;
        }
        Ok(())
    }

    /// The live program always consumes the original verified graph. A change
    /// in delivery layout or metadata must never supply a different patch base.
    pub(super) fn encode(
        cache: Option<Self>,
        verified: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(VerifiedCompactProgram, Option<Pending>)> {
        let Some(request) = cache else {
            return Ok((verified, None));
        };
        let artifact = CompactArtifact::from_verified(verified, cancel)?;
        let pending = exact_packages(&artifact, cancel).map(|files| Pending { request, files });
        cancel.check()?;
        Ok((artifact.into_parts().0, pending))
    }
}

fn exact_packages(
    artifact: &CompactArtifact,
    cancel: &CancellationToken,
) -> Option<Vec<PackageBytes>> {
    if !artifact.program().diagnostics_preserved() {
        return None;
    }
    let files = artifact.to_packages(cancel).ok()?;
    let (root, deps) = files.split_first()?;
    let mut companions = Vec::new();
    companions.try_reserve_exact(deps.len()).ok()?;
    for file in deps {
        cancel.check().ok()?;
        companions.push(file.bytes.as_slice());
    }
    let (_, same) = artifact
        .verify_export(&root.bytes, &companions, cancel)
        .ok()?;
    same.then_some(files)
}

pub(super) struct Pending {
    request: Request,
    files: Vec<PackageBytes>,
}

impl Pending {
    pub(super) fn publish(self, cancel: &CancellationToken) -> Result<()> {
        let mut sizes = Vec::new();
        let mut parts = Vec::new();
        let Some(count) = self.files.len().checked_mul(2) else {
            return Ok(());
        };
        if sizes.try_reserve_exact(self.files.len()).is_err()
            || parts.try_reserve_exact(count).is_err()
        {
            return Ok(());
        }
        for file in &self.files {
            cancel.check()?;
            sizes.push((file.bytes.len() as u64).to_le_bytes());
        }
        for (size, file) in sizes.iter().zip(&self.files) {
            cancel.check()?;
            parts.push(size.as_slice());
            parts.push(file.bytes.as_slice());
        }
        self.request.ticket.publish(
            self.request.identity.exact,
            &parts,
            &self.request.generation,
            cancel,
        )
    }
}
