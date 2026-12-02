//! Declared module visibility, shared by source analysis and executable metadata.
use kagari_common::identity::ModuleIdentity;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Visibility {
    Private,
    PublicSuper,
    Public,
    PublicCrate,
}

impl Visibility {
    pub fn allows(self, owner: &ModuleIdentity, accessor: &ModuleIdentity) -> bool {
        if self == Self::Public {
            return true;
        }
        if owner.package() != accessor.package() {
            return false;
        }
        accessor.path_prefix_starts_with(accessor.path_len(), owner, self.scope_len(owner))
    }

    /// Whether a re-export's complete access scope stays within this declaration's scope.
    pub fn allows_reexport(
        self,
        owner: &ModuleIdentity,
        exported: Self,
        exporter: &ModuleIdentity,
    ) -> bool {
        if self == Self::Public {
            return true;
        }
        if exported == Self::Public || owner.package() != exporter.package() {
            return false;
        }
        exporter.path_prefix_starts_with(exported.scope_len(exporter), owner, self.scope_len(owner))
    }

    fn scope_len(self, owner: &ModuleIdentity) -> usize {
        match self {
            Self::Private => owner.path_len(),
            Self::PublicSuper => owner.path_len().saturating_sub(1),
            Self::PublicCrate => 0,
            Self::Public => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reexport_checks_the_exported_scope_not_just_the_exporter() {
        let owner = ModuleIdentity::new("game", ["combat"]).unwrap();
        let child = owner.child("damage").unwrap();
        assert!(Visibility::Private.allows(&owner, &owner));
        assert!(!Visibility::Private.allows_reexport(&owner, Visibility::PublicSuper, &owner));
        assert!(Visibility::Private.allows_reexport(&owner, Visibility::PublicSuper, &child));
    }
}
