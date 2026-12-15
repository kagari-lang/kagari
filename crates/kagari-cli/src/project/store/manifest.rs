//! Only content digests select managed files. Recorded paths are checked
//! against that derivation and never joined to a filesystem root directly.
use super::{digest, failure, json, valid_digest};
use crate::{CliError, project::output::Delivery, report::product::Product};
use kagari_base::decode_limits::bounded_vec;
use kagari_bytecode::{
    artifact::{ArtifactKind, MAX_DEPENDENCIES},
    wire::MAX_FILE_BYTES,
};
use kagari_package::identity::PackageSelection;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::BTreeSet,
    iter,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Owner {
    pub workspace: String,
    pub family: String,
    pub name: String,
    selection: String,
    profile: String,
    pub kind: String,
}

impl Owner {
    pub fn new(
        workspace: &str,
        profile: &str,
        selection: &PackageSelection,
        kind: ArtifactKind,
    ) -> Self {
        Self {
            workspace: workspace.into(),
            family: selection.family.package_id().as_str().to_owned(),
            name: selection.family.name().into(),
            selection: selection.fingerprint().to_string(),
            profile: profile.into(),
            kind: kind.extension().into(),
        }
    }

    pub fn scope(&self) -> Result<String, CliError> {
        Ok(digest(&json(self)?))
    }

    pub fn validate(&self, profile: &str, scope: &str) -> Result<(), CliError> {
        if self.profile != profile
            || !matches!(self.kind.as_str(), "kbc" | "kapp")
            || !valid_digest(&self.workspace)
            || !valid_digest(&self.selection)
            || !self
                .family
                .strip_prefix("source-package:")
                .is_some_and(valid_digest)
            || self.scope()? != scope
        {
            return Err(failure("invalid generation owner"));
        }
        Ok(())
    }

    pub fn export(&self, dir: &Path) -> PathBuf {
        // An unchecked manifest name must never become a path component.
        let stem = if !self.name.is_empty()
            && self.name.len() <= 128
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            && !reserved(&self.name)
        {
            &self.name
        } else {
            "package"
        };
        dir.join(format!("{stem}.{}", self.kind))
    }
}

fn reserved(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "con" | "nul" | "prn" | "aux")
        || matches!(
            name.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub name: String,
    pub digest: String,
    pub length: usize,
    path: String,
}

impl Entry {
    fn new(name: &str, kind: &str, bytes: &[u8]) -> Self {
        let digest = digest(bytes);
        Self {
            name: name.into(),
            path: format!("deps/{digest}.{kind}"),
            digest,
            length: bytes.len(),
        }
    }

    pub fn file(&self) -> &str {
        &self.path["deps/".len()..]
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Generation {
    seal: String,
    pub scope: String,
    pub kind: String,
    pub input: String,
    pub root: Entry,
    #[serde(deserialize_with = "dependencies")]
    pub dependencies: Vec<Entry>,
}

fn dependencies<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Entry>, D::Error> {
    bounded_vec(d, MAX_DEPENDENCIES, "generation dependencies")
}

impl Generation {
    pub fn new(owner: &Owner, input: String, delivery: &Delivery) -> Result<Self, CliError> {
        let mut generation = Self {
            seal: String::new(),
            scope: owner.scope()?,
            kind: owner.kind.clone(),
            input,
            root: Entry::new(&owner.name, &owner.kind, &delivery.root),
            dependencies: delivery
                .dependencies
                .iter()
                .map(|(name, bytes)| Entry::new(name, "kbc", bytes))
                .collect(),
        };
        generation.seal = generation.seal()?;
        generation.validate(owner)?;
        Ok(generation)
    }

    // Bind the ordered table to its input. Like the object digests, this
    // detects stale or damaged metadata, it does not authenticate a writer.
    fn seal(&self) -> Result<String, CliError> {
        Ok(digest(&json(&(
            "kagari generation",
            &self.scope,
            &self.input,
            &self.kind,
            &self.root,
            &self.dependencies,
        ))?))
    }

    pub fn validate(&self, owner: &Owner) -> Result<(), CliError> {
        if self.seal != self.seal()?
            || self.scope != owner.scope()?
            || self.kind != owner.kind
            || !valid_digest(&self.input)
            || self.root.name != owner.name
            || self.dependencies.len() > MAX_DEPENDENCIES
            || (self.kind == "kapp" && !self.dependencies.is_empty())
        {
            return Err(failure("inconsistent generation"));
        }
        let mut remaining = MAX_FILE_BYTES;
        let mut seen = BTreeSet::new();
        for (index, entry) in self.entries().enumerate() {
            let kind = if index == 0 { &owner.kind } else { "kbc" };
            if !valid_digest(&entry.digest)
                || entry.path != format!("deps/{}.{kind}", entry.digest)
                || entry.length == 0
                || entry.length > remaining
                || !seen.insert(&entry.digest)
            {
                return Err(failure("invalid generation product"));
            }
            remaining -= entry.length;
        }
        Ok(())
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        iter::once(&self.root).chain(&self.dependencies)
    }

    pub fn product(&self, profile: &Path) -> Product {
        Product {
            name: self.root.name.clone(),
            kind: if self.kind == "kbc" { "kbc" } else { "kapp" },
            path: profile.join(&self.root.path),
            project: true,
            dependencies: self
                .dependencies
                .iter()
                .map(|entry| (entry.name.clone(), profile.join(&entry.path)))
                .collect(),
        }
    }
}
