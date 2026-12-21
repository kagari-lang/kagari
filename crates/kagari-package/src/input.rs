use crate::{
    error::PackageError,
    identity::PackageFamily,
    modules::{SourceInput, VirtualSources},
    path,
};
use kagari_base::cancellation::CancellationToken;
use std::collections::BTreeSet;

/// Directory discovery within the same approved root used for source reads.
pub trait InputTree: SourceInput {
    /// Whether a single project acquisition may reuse a package discovery.
    /// A positive answer covers text, origins, canonical keys, missing paths
    /// and read failures until that request returns. Independent acquisitions
    /// always read again. Mutable providers default to fresh observations.
    fn stable_during_capture(&self) -> bool {
        false
    }

    /// Identifies a package using the [canonical key](crate::modules::SourceText::key)
    /// of a manifest read by this provider, never its display origin or workspace-relative path.
    fn package_family(&self, manifest_key: &str, name: &str)
    -> Result<PackageFamily, PackageError>;

    /// Returns immediate directory names, in deterministic order. Missing directories
    /// produce an empty list. Access errors and exhausted budgets remain errors.
    fn directories(
        &self,
        directory: &str,
        max_entries: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, PackageError>;
}

impl InputTree for VirtualSources {
    fn stable_during_capture(&self) -> bool {
        true
    }

    fn package_family(
        &self,
        manifest_key: &str,
        name: &str,
    ) -> Result<PackageFamily, PackageError> {
        PackageFamily::virtual_manifest(self.project_source_id()?, manifest_key, name)
    }

    fn directories(
        &self,
        directory: &str,
        max_entries: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, PackageError> {
        let directory = path::join(
            "",
            if directory.is_empty() { "." } else { directory },
            directory,
        )?;
        let prefix = if directory.is_empty() {
            String::new()
        } else {
            format!("{directory}/")
        };
        let mut children = BTreeSet::new();
        for name in self.files.keys() {
            cancel.check()?;
            if let Some(rest) = name.strip_prefix(&prefix)
                && let Some((child, _)) = rest.split_once('/')
            {
                children.insert(child.to_owned());
                if children.len() > max_entries {
                    return Err(PackageError::input(
                        &directory,
                        "directory discovery exceeds limit",
                    ));
                }
            }
        }
        cancel.check()?;
        Ok(children.into_iter().collect())
    }
}
