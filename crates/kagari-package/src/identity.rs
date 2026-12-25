use crate::{error::PackageError, path};
use blake3::Hasher;
use kagari_base::identity::{PackageDependency, PackageId};
use kagari_source::package::PackageSelectionFingerprint;
use semver::Version;

pub(crate) const MAX_PACKAGE_NAME_BYTES: usize = 256;

/// A package name and its acquisition origin, independent of versions and source edits.
///
/// Filesystem origins use the canonical manifest key, virtual origins use an
/// explicit source ID and normalized manifest key, and host origins use an
/// explicit source ID. Workspace membership and import aliases are not identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackageFamily {
    name: String,
    origin: PackageOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum PackageOrigin {
    Filesystem {
        manifest_key: String,
    },
    Virtual {
        source_id: String,
        manifest_key: String,
    },
    Host {
        source_id: String,
    },
}

impl PackageFamily {
    /// Captures an explicit host source family. The source ID is not a catalog
    /// lookup key or a revision; keep it stable across revisions of this source.
    ///
    /// Returns an error if the source ID or package name is invalid.
    pub fn host(source_id: &str, name: &str) -> Result<Self, PackageError> {
        Self::from_origin(
            name.into(),
            PackageOrigin::Host {
                source_id: source_id.into(),
            },
        )
    }

    pub(crate) fn filesystem(manifest_key: &str, name: &str) -> Result<Self, PackageError> {
        Self::from_origin(
            name.into(),
            PackageOrigin::Filesystem {
                manifest_key: manifest_key.into(),
            },
        )
    }

    /// Identifies a manifest in a host-owned virtual input tree. The source ID
    /// stays the same across captures of that tree, not across unrelated projects.
    /// Rejects an invalid source ID, package name or noncanonical manifest key.
    pub fn virtual_manifest(
        source_id: &str,
        manifest_key: &str,
        name: &str,
    ) -> Result<Self, PackageError> {
        Self::from_origin(
            name.into(),
            PackageOrigin::Virtual {
                source_id: source_id.into(),
                manifest_key: manifest_key.into(),
            },
        )
    }

    fn from_origin(name: String, origin: PackageOrigin) -> Result<Self, PackageError> {
        let family = Self { name, origin };
        family.validate()?;
        Ok(family)
    }

    fn validate(&self) -> Result<(), PackageError> {
        if self.name.is_empty()
            || self.name.len() > MAX_PACKAGE_NAME_BYTES
            || self.name.chars().any(char::is_control)
        {
            return Err(PackageError::input(
                "package family",
                "invalid family package name",
            ));
        }
        match &self.origin {
            PackageOrigin::Filesystem { manifest_key } => {
                // The provider canonicalizes this key; reading a family never consults the filesystem.
                if manifest_key.is_empty() || manifest_key.contains('\0') {
                    return Err(PackageError::input(
                        "package family",
                        "invalid filesystem manifest key",
                    ));
                }
            }
            PackageOrigin::Virtual {
                source_id,
                manifest_key,
            } => {
                validate_source_id(source_id)?;
                if manifest_key.is_empty()
                    || path::join("", manifest_key, "package family")? != *manifest_key
                {
                    return Err(PackageError::input(
                        "package family",
                        "expected a normalized virtual manifest key",
                    ));
                }
            }
            PackageOrigin::Host { source_id } => validate_source_id(source_id)?,
        }
        Ok(())
    }

    /// Returns the explicit source ID of a host family, not its dependency catalog key.
    pub fn host_source(&self) -> Option<&str> {
        match &self.origin {
            PackageOrigin::Host { source_id } => Some(source_id),
            _ => None,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Derives the common semantic identity using an unambiguous domain-separated hash.
    /// The reserved `source-package:` prefix separates source families from installed
    /// provider spellings; installation still checks identity collisions explicitly.
    pub fn package_id(&self) -> PackageId {
        let mut hasher = Hasher::new_derive_key("kagari source package family v1");
        hash_field(&mut hasher, self.name.as_bytes());
        match &self.origin {
            PackageOrigin::Filesystem { manifest_key } => {
                hash_field(&mut hasher, b"filesystem");
                hash_field(&mut hasher, manifest_key.as_bytes());
            }
            PackageOrigin::Virtual {
                source_id,
                manifest_key,
            } => {
                hash_field(&mut hasher, b"virtual");
                hash_field(&mut hasher, source_id.as_bytes());
                hash_field(&mut hasher, manifest_key.as_bytes());
            }
            PackageOrigin::Host { source_id } => {
                hash_field(&mut hasher, b"host");
                hash_field(&mut hasher, source_id.as_bytes());
            }
        }
        PackageId::from(format!("source-package:{}", hasher.finalize().to_hex()))
    }
}

/// Acquisition revision, separate from the current source snapshot's content hash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceRevision {
    /// Local source is mutable; editing it does not by itself rewrite the lock.
    Local,
    /// An exact immutable revision promised by the supplying host.
    Host(String),
}

/// An exact graph selection. A Program may contain only one selection per family.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackageSelection {
    pub family: PackageFamily,
    pub version: Version,
    pub revision: SourceRevision,
}

impl PackageSelection {
    /// Fingerprints the selected family, version and acquisition revision.
    /// Source edits and dependency aliases are tracked separately.
    pub fn fingerprint(&self) -> PackageSelectionFingerprint {
        let mut hash = Hasher::new_derive_key("kagari selected package input v1");
        self.hash_into(&mut hash);
        (*hash.finalize().as_bytes()).into()
    }

    pub(crate) fn hash_into(&self, hash: &mut Hasher) {
        hash_field(hash, self.family.package_id().as_str().as_bytes());
        hash_field(hash, self.version.to_string().as_bytes());
        match &self.revision {
            SourceRevision::Local => hash_field(hash, b"local"),
            SourceRevision::Host(revision) => {
                hash_field(hash, b"host");
                hash_field(hash, revision.as_bytes());
            }
        }
    }

    /// Project a resolved edge using the selected family, not the manifest's requested name.
    pub(crate) fn dependency(&self, name: &str) -> PackageDependency {
        PackageDependency {
            name: name.into(),
            target: self.family.package_id(),
        }
    }
}

pub(crate) fn hash_field(hash: &mut Hasher, field: &[u8]) {
    hash.update(&(field.len() as u64).to_le_bytes());
    hash.update(field);
}

pub(crate) fn validate_source_id(source_id: &str) -> Result<(), PackageError> {
    if source_id.is_empty()
        || source_id.len() > 256
        || source_id.chars().any(char::is_whitespace)
        || source_id.chars().any(char::is_control)
    {
        return Err(PackageError::input(
            "package source ID",
            "source ID must be 1..=256 bytes without whitespace or control characters",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
