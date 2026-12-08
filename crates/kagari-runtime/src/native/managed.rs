//! Exact declaration metadata for Compact managed Native carriers.

use kagari_base::identity::{
    DefinitionKind, MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
    definition::DefinitionId,
};
use kagari_types::ty::Ty;

/// The script declaration of a Rust managed Native carrier. This describes a
/// type, not a payload layout, storage registration, or capability.
///
/// An explicit descriptor path is required; the Rust name is not a script ID.
/// ```compile_fail
/// use kagari_derive::KagariType;
/// #[derive(KagariType)]
/// struct Unmapped;
/// ```
pub trait ManagedType: 'static {
    const TARGET: NativeTarget;

    /// The closed script arguments of this Rust carrier, in declaration order.
    /// Each Rust carrier names a single application for its entire lifetime.
    fn type_arguments() -> Vec<Ty> {
        Vec::new()
    }
}

/// The exact package, lexical module path, and name of a top-level opaque
/// `native struct`. Use the owning declaration, not an import alias.
#[derive(Clone, Copy, Debug)]
pub struct NativeTarget {
    package: &'static str,
    module: &'static [&'static str],
    name: &'static str,
}

impl NativeTarget {
    /// Identify the authored Native declaration for this carrier.
    /// Panics on empty components or a module path beyond the identity limits.
    /// Registration still checks that the authorized declaration actually exists.
    pub const fn new(
        package: &'static str,
        module: &'static [&'static str],
        name: &'static str,
    ) -> Self {
        assert!(
            !package.is_empty() && !name.is_empty(),
            "empty Native target name"
        );
        assert!(
            module.len() <= MAX_IDENTITY_PATH_SEGMENTS,
            "Native target module path too deep"
        );
        let mut bytes = 0;
        let mut index = 0;
        while index < module.len() {
            let segment = module[index];
            assert!(!segment.is_empty(), "empty Native target module segment");
            assert!(
                segment.len() <= MAX_IDENTITY_PATH_BYTES - bytes,
                "Native target module path too long"
            );
            bytes += segment.len();
            index += 1;
        }
        Self {
            package,
            module,
            name,
        }
    }

    pub(crate) fn declaration(self) -> DefinitionId {
        let owner = ModuleIdentity::new(self.package, self.module)
            .expect("bounded Native target module path");
        DefinitionId::root(owner)
            .and_then(|root| root.child(DefinitionKind::NativeType, self.name, 0))
            .expect("bounded top-level Native target identity")
    }
}
