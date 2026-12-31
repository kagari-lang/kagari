//! Same-process export only. Independent admission never consumes the
//! encoder's preservation result.

use super::{
    ArtifactKind, CompactArtifact, CompactArtifactError, PackageBytes, check_cancel, framing,
};
use crate::{
    program::CompactProgram,
    wire::{
        CompactCodecError as Error,
        archive::{self, Delivery},
        io::{Budget, reserve},
    },
};
use kagari_base::{cancellation::CancellationToken, observe};
use std::{collections::BTreeSet, iter};

impl CompactArtifact {
    /// Encode the complete closure. The flag permits binding only these exact
    /// bytes, never admission or execution of another input.
    #[doc(hidden)]
    pub fn encode_delivery(
        &self,
        kind: ArtifactKind,
        verify: bool,
        cancel: &CancellationToken,
    ) -> Result<(Vec<PackageBytes>, bool), CompactArtifactError> {
        check_cancel(cancel)?;
        let stage = observe::span("delivery.encode");
        let delivery = match kind {
            ArtifactKind::Package => Delivery::Package,
            ArtifactKind::Application => Delivery::Application,
        };
        let (files, mut exact) = self.encode_files(delivery, archive::installed(), cancel)?;
        let tail = validate(self.program.program(), kind, &files, cancel)?;
        match (&self.source, tail) {
            (Some(source), Some(bytes)) => {
                let budget = Budget::new(bytes.len());
                for document in &source.documents {
                    check_cancel(cancel)?;
                    budget.owned(document.uri.len())?;
                }
            }
            (None, None) => {}
            _ => return Err(Error::Invalid("unexpected build delivery source").into()),
        }
        drop(stage);
        if verify || cfg!(any(debug_assertions, test)) {
            let _stage = observe::span("delivery.verify");
            let mut deps = Vec::new();
            reserve(&mut deps, files.len() - 1)?;
            deps.extend(files[1..].iter().map(|file| file.bytes.as_slice()));
            let (actual, same) = self.verify_export(&files[0].bytes, &deps, cancel)?;
            if actual != kind {
                return Err(Error::Invalid("unexpected build delivery kind").into());
            }
            exact &= same;
            if let (Some(source), Some(bytes)) = (&self.source, tail) {
                let manifest = self
                    .program
                    .program()
                    .source_manifest
                    .as_ref()
                    .ok_or(Error::Invalid("missing source manifest"))?;
                let decoded =
                    framing::decode_source(bytes, manifest, source.executable_fingerprint, cancel)?;
                if decoded != *source {
                    return Err(Error::Invalid("build delivery source differs").into());
                }
            }
        }
        check_cancel(cancel)?;
        Ok((files, exact))
    }
}

pub(super) fn validate<'a>(
    program: &CompactProgram,
    kind: ArtifactKind,
    files: &'a [PackageBytes],
    cancel: &CancellationToken,
) -> Result<Option<&'a [u8]>, Error> {
    let owner = &program.modules[program.root.index()];
    let root = owner.package();
    if root.is_empty() || owner.realization_of.is_some() {
        return Err(Error::Invalid("root package identity"));
    }
    let mut expected = BTreeSet::new();
    for module in &program.modules {
        check_cancel(cancel)?;
        if module.package().is_empty() || module.identity.package().is_empty() {
            return Err(Error::Invalid("empty package identity"));
        }
        if kind == ArtifactKind::Package && module.package() != root {
            expected.insert(module.package());
        }
    }
    if files.len().checked_sub(1) != Some(expected.len()) {
        return Err(Error::Invalid("unexpected build delivery shape"));
    }
    let mut tail = None;
    for (i, (id, file)) in iter::once(root).chain(expected).zip(files).enumerate() {
        check_cancel(cancel)?;
        if file.root != (i == 0) || file.id != id.as_str() {
            return Err(Error::Invalid("unexpected build delivery owner or order"));
        }
        let (payload, source) = framing::decode(&file.bytes)?;
        if i == 0 {
            tail = source;
        } else if source.is_some() {
            return Err(Error::Invalid("unexpected dependency source"));
        }
        archive::check_file(payload, kind, i == 0, id)?;
    }
    Ok(tail)
}
