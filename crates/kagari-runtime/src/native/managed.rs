//! Resolve module-relative names and exact Native targets at registration.

use std::iter;

use kagari_base::identity::{
    DefinitionKind, MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
    definition::DefinitionId,
};
use kagari_types::ty::{NominalTy, Ty};

use super::binding::ReferenceType;

/// The module registering this payload supplies its declaration owner.
pub enum ModuleRelative {}

/// The carrier already describes an exact script type.
pub enum ExactTarget {}

/// A Native payload name resolved at installation. The name alone never
/// authorizes access to a script declaration or to an actor's payload.
pub trait NativeIdentity: 'static {
    type Origin;
    const NAME: &'static str;

    /// Optional exact module and name for a provider-defined carrier.
    const PATH: Option<&'static str> = None;

    /// An exact carrier must match the entire installed type, including arguments.
    fn exact_type() -> Option<Ty> {
        None
    }
}

impl<T: ManagedType> NativeIdentity for T {
    type Origin = ExactTarget;
    const NAME: &'static str = T::TARGET.name();

    fn exact_type() -> Option<Ty> {
        Some(T::ty())
    }
}

/// Resolve a closed, top-level opaque declaration for a registration.
/// The caller still has to verify the declaration and bind its Rust storage.
pub fn native_type<T: NativeIdentity>(id: &DefinitionId) -> Option<Ty> {
    if id.depth() != 1
        || id.kind() != Some(DefinitionKind::NativeType)
        || id.name() != Some(T::NAME)
        || id.occurrence() != Some(0)
    {
        return None;
    }
    if let Some(path) = T::PATH {
        let owner = id.module();
        let target = iter::once(owner.package().as_str())
            .chain(owner.segments())
            .chain([T::NAME]);
        if !path.split("::").eq(target) {
            return None;
        }
    }
    let ty = Ty::native_object(NominalTy {
        declaration: id.clone(),
        arguments: Vec::new(),
        associated_types: Default::default(),
    });
    T::exact_type()
        .is_none_or(|target| target == ty)
        .then_some(ty)
}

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
///
/// A rename on a derived carrier must agree with the descriptor's name.
/// ```compile_fail,E0080
/// use kagari_derive::NativeType;
/// use kagari_runtime::compact::NativeTarget;
/// const COUNTER: NativeTarget = NativeTarget::new("game", &[], "Counter");
/// #[derive(Clone, Copy, Debug, NativeType)]
/// #[kagari(name = "Score", target = COUNTER)]
/// struct Score(i32);
/// ```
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

    /// The declared short name, without the package or module path.
    pub const fn name(self) -> &'static str {
        self.name
    }

    pub fn declaration(self) -> DefinitionId {
        let owner = ModuleIdentity::new(self.package, self.module)
            .expect("bounded Native target module path");
        DefinitionId::root(owner)
            .and_then(|root| root.child(DefinitionKind::NativeType, self.name, 0))
            .expect("bounded top-level Native target identity")
    }
}
