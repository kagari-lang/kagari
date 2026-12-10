//! Module and package ownership rules for semantic receivers and impls.

use crate::{
    language::constructors::NativeTypeConstructor,
    scalar::BuiltinType,
    ty::{Ty, TyKind, validation::nominal_identity_valid},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use std::iter;

/// Inherent methods belong to the receiver's resolved defining module.
pub fn owns_inherent_methods(module: &ModuleIdentity, defining: Option<ModuleIdentity>) -> bool {
    defining.as_ref() == Some(module)
}

/// Check an authored impl's ordered inputs, not its bounds or associated outputs.
/// Kagari has no transparent fundamental wrapper: a constructor covers its arguments
/// but is local only by its own identity. An unresolved projection is not a constructor.
/// Visibility and the validity of reserved constructor declarations are checked separately.
pub fn trait_impl_orphan_error(
    module: &ModuleIdentity,
    interface: &DefinitionId,
    receiver: &Ty,
    arguments: &[Ty],
) -> Option<&'static str> {
    if interface.module().package() == module.package() {
        return None;
    }
    for input in iter::once(receiver).chain(arguments) {
        if matches!((input).kind(), TyKind::Parameter(_))
            || matches!((input).kind(), TyKind::Projection { .. }) && input.contains_parameter()
        {
            return Some("uncovered impl parameter before the first local type");
        }
        if receiver_owner(input, |kind| Some(kind.declaration().module().clone()))
            .is_some_and(|owner| owner.package() == module.package())
        {
            return None;
        }
    }
    Some("the impl package must own the trait or an input type")
}

/// Resolve an intrinsic or nominal owner, or ask for a declared constructor owner.
/// The caller establishes declaration membership; this checks only nominal kind.
pub fn receiver_owner(
    ty: &Ty,
    constructor_owner: impl FnOnce(NativeTypeConstructor) -> Option<ModuleIdentity>,
) -> Option<ModuleIdentity> {
    if let Some((id, kind)) = ty.nominal_identity() {
        return nominal_identity_valid(id, kind).then(|| id.module().clone());
    }
    let core = |segment| {
        Some(ModuleIdentity::new("kagari-core", [segment]).expect("fixed builtin module path"))
    };
    let constructor = match ty.kind() {
        TyKind::Builtin(BuiltinType::Char) => return core("char"),
        // Primitive scalar identity is part of language semantics, not a library recipe.
        TyKind::Builtin(kind) if *kind != BuiltinType::String => return core("num"),
        TyKind::Builtin(BuiltinType::String) => NativeTypeConstructor::String,
        TyKind::Array(..) => return core("array"),
        TyKind::Range(_, kind) => NativeTypeConstructor::Range(*kind),
        _ => return None,
    };
    constructor_owner(constructor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_inherent_methods_require_the_defining_module() {
        let defining = NativeTypeConstructor::String.declaration().module().clone();
        let facade = ModuleIdentity::new("kagari-std", ["string"]).unwrap();
        assert!(owns_inherent_methods(&defining, Some(defining.clone())));
        assert!(!owns_inherent_methods(&facade, Some(defining)));
        assert!(!owns_inherent_methods(&facade, None));
    }
}
