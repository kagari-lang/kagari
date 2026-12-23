//! One check witness per selected root. The output record is a valid
//! starting point, never a replacement for independent delivery admission.
//! Keep only the differing middle of a later check when a build is present.
use super::{
    Owner, Target, check, check_owner, revision_checked,
    sessions::{self, visit},
};
use crate::{CliError, storage::directory};
use blake3::Hash;
use kagari::engine::source::driver::incremental::Generation;
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_bytecode::artifact::ArtifactKind;
use kagari_package::snapshot::ProgramInputs;
use std::slice;

pub(super) struct Verdict {
    pub owner: Owner,
    base: Vec<u8>,
    binding: [u8; 32],
    package: bool,
    observed: Option<Hash>,
    previous: Vec<Vec<u8>>,
    limit: usize,
}

impl Verdict {
    pub fn owner(target: &Target, inputs: &ProgramInputs) -> Owner {
        Owner::new(&target.workspace, target.profile, inputs.root(), "check")
    }

    // A build replaces the overlay with a reference to its new base.
    // The last byte selects the preferred output, never its validity.
    pub fn reference(id: Hash, kind: ArtifactKind) -> Vec<u8> {
        let mut bytes = id.as_bytes().to_vec();
        bytes.push(u8::from(kind == ArtifactKind::Package));
        bytes
    }

    // Do not overwrite a concurrent publication with a stale full copy.
    pub fn current(&self, target: &Target, cancel: &CancellationToken) -> Result<bool, CliError> {
        Ok(self.observed == Self::overlay(target, &self.owner, self.limit, 0, cancel)?.0)
    }

    fn overlay(
        target: &Target,
        owner: &Owner,
        limit: usize,
        mut budget: usize,
        cancel: &CancellationToken,
    ) -> Result<(Option<Hash>, Vec<u8>), CliError> {
        let scope = owner.scope()?;
        let dir = target.profile_dir().join("roots").join(&scope);
        let mut overlay = Vec::new();
        let mut observed = None;
        if directory(&dir, false)? {
            check_owner(&dir, owner)?;
            if sessions::receipt(&dir, &scope)?.is_some() {
                observed = visit(&dir, &scope, limit, &mut budget, cancel, |_, bytes| {
                    observe::count("session.verdict_bytes", bytes.len());
                    overlay = bytes;
                    false
                })?;
            }
        }
        Ok((observed, overlay))
    }

    pub fn read(
        target: &Target,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> Result<Self, CliError> {
        let _stage = observe::span("session.verdict");
        let limit = sessions::root_limit(inputs, cancel)?;
        let owner = Self::owner(target, inputs);
        let (observed, mut overlay) = Self::overlay(target, &owner, limit, limit, cancel)?;
        let mut base = Vec::new();
        let mut binding = [0; 32];
        let mut package = false;
        let mut kinds = [ArtifactKind::Application, ArtifactKind::Package];
        if overlay.pop() == Some(1) {
            kinds.reverse();
        }
        for kind in kinds {
            let output = Owner::new(
                &target.workspace,
                target.profile,
                inputs.root(),
                kind.extension(),
            );
            let scope = output.scope()?;
            let dir = target.profile_dir().join("roots").join(&scope);
            let Some(revision) = revision_checked(&dir, &output)? else {
                continue;
            };
            if let Some((id, bytes)) = sessions::output(&dir, &scope, &revision, limit, cancel)? {
                binding = *id.as_bytes();
                base = Generation::from_output(bytes);
                package = kind == ArtifactKind::Package;
                break;
            }
        }
        let previous = expand(&base, &binding, overlay, limit)
            .into_iter()
            .collect();
        check(cancel)?;
        Ok(Self {
            owner,
            observed,
            base,
            binding,
            package,
            previous,
            limit,
        })
    }

    pub fn previous(&self) -> &[Vec<u8>] {
        if self.previous.is_empty() && !self.base.is_empty() {
            slice::from_ref(&self.base)
        } else {
            &self.previous
        }
    }

    pub fn encode(
        &self,
        next: Vec<u8>,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, CliError> {
        if next.is_empty()
            || next.len() > self.limit
            || self.previous().first().is_some_and(|prior| prior == &next)
        {
            return Ok(None);
        }
        let Some(mut bytes) = encode(&self.base, &self.binding, next, self.limit - 1, cancel)?
        else {
            return Ok(None);
        };
        bytes.push(u8::from(self.package));
        Ok(Some(bytes))
    }
}

fn encode(
    base: &[u8],
    binding: &[u8; 32],
    mut next: Vec<u8>,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Option<Vec<u8>>, CliError> {
    check(cancel)?;
    let (mut head, mut tail) = (0, 0);
    // The outer words include lengths and a seal. They usually change
    // even when most of the framed contents are byte-identical.
    if let (Some(old), Some(new)) = (middle(base), middle(&next)) {
        head = common(old, new, false, cancel)?;
        tail = common(&old[head..], &new[head..], true, cancel)?;
    }
    let Some(len) = (next.len() - head - tail).checked_add(40) else {
        return Ok(None);
    };
    if len > limit {
        return Ok(None);
    }
    if head + tail == 0 {
        if next.try_reserve_exact(41).is_err() {
            return Ok(None);
        }
        next.splice(..0, binding.iter().copied().chain([0; 8]));
        return Ok(Some(next));
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(len + 1).is_err() {
        return Ok(None);
    }
    out.extend_from_slice(binding);
    out.extend_from_slice(&(head as u32).to_le_bytes());
    out.extend_from_slice(&(tail as u32).to_le_bytes());
    out.extend_from_slice(&next[..32]);
    out.extend_from_slice(&next[32 + head..next.len() - 32 - tail]);
    out.extend_from_slice(&next[next.len() - 32..]);
    Ok(Some(out))
}

fn middle(data: &[u8]) -> Option<&[u8]> {
    data.get(32..data.len().checked_sub(32)?)
}

fn common(
    a: &[u8],
    b: &[u8],
    reverse: bool,
    cancel: &CancellationToken,
) -> Result<usize, CliError> {
    let len = a.len().min(b.len());
    let mut pos = 0;
    while pos < len {
        check(cancel)?;
        let n = (len - pos).min(64 * 1024);
        let first = if reverse { a.len() - pos - n } else { pos };
        let second = if reverse { b.len() - pos - n } else { pos };
        if a[first..first + n] != b[second..second + n] {
            break;
        }
        pos += n;
    }
    Ok(pos)
}

fn expand(base: &[u8], binding: &[u8; 32], mut bytes: Vec<u8>, limit: usize) -> Option<Vec<u8>> {
    let (header, patch) = bytes.split_first_chunk::<40>()?;
    let head = u32::from_le_bytes(header[32..36].try_into().ok()?) as usize;
    let tail = u32::from_le_bytes(header[36..].try_into().ok()?) as usize;
    let same = head.checked_add(tail)?;
    if header[..32] != *binding {
        return None;
    }
    if same == 0 {
        bytes.drain(..40);
        return Some(bytes);
    }
    let old = middle(base)?;
    let len = patch.len().checked_add(same)?;
    if same > old.len() || len > limit {
        return None;
    }
    let mut out = Vec::new();
    out.try_reserve_exact(len).ok()?;
    out.extend_from_slice(patch.get(..32)?);
    out.extend_from_slice(&old[..head]);
    out.extend_from_slice(middle(patch)?);
    out.extend_from_slice(&old[old.len() - tail..]);
    out.extend_from_slice(&patch[patch.len() - 32..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_overlay_requires_its_exact_base_and_bounded_ranges() {
        let cancel = CancellationToken::default();
        let base = vec![7; 240_000];
        let mut next = base.clone();
        next.splice(94_000..94_100, [9; 20]);
        next[0] = 1;
        *next.last_mut().unwrap() = 3;
        let binding = [6; 32];
        let limit = base.len();
        let mut patch = encode(&base, &binding, next.clone(), limit, &cancel)
            .unwrap()
            .unwrap();
        assert!(patch.len() < next.len() / 2);
        assert_eq!(
            expand(&base, &binding, patch.clone(), limit).as_deref(),
            Some(next.as_slice())
        );
        assert!(expand(&base, &[5; 32], patch.clone(), limit).is_none());
        assert!(expand(&base, &binding, patch.clone(), next.len() - 1).is_none());
        assert!(expand(&base, &binding, patch[..41].to_vec(), limit).is_none());
        patch[32..40].fill(255);
        assert!(expand(&base, &binding, patch.clone(), limit).is_none());

        let full = encode(&[], &[0; 32], next.clone(), limit, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(expand(&[], &[0; 32], full, limit), Some(next));
    }
}
