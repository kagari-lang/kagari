//! Executable checks for language declarations with installed representation or policy.

use crate::declarations::{
    TraitDef, TypeDef, TypeDefKind, callable::MethodPolicy, native::NativeStorageLayout,
};
use kagari_common::identity::definition::DefinitionId;
use kagari_types::language::{comparison, requirements, schema};

/// Validate the exact authored constructor and its executable declaration family.
pub fn constructor_shape_valid(owner: &DefinitionId, actual: &TypeDef) -> bool {
    matches!(actual.kind, TypeDefKind::Native(_))
        && schema::constructor_shape_valid(owner, &actual.semantic())
}

/// Validate the canonical Future declaration and its required executable storage layout.
pub fn future_shape_valid(owner: &DefinitionId, actual: &TypeDef) -> bool {
    actual.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Future)
        && schema::future_shape_valid(owner, &actual.semantic())
}

/// Validate a comparison protocol without introducing Host or receiver-loan policy.
pub fn comparison_trait_shape_valid(owner: &DefinitionId, actual: &TraitDef) -> bool {
    policy_free_methods(actual) && comparison::trait_shape_valid(owner, &actual.semantic())
}

/// Validate an operation protocol or companion without introducing executable access policy.
pub fn operation_trait_shape_valid(owner: &DefinitionId, actual: &TraitDef) -> bool {
    policy_free_methods(actual) && requirements::trait_shape_valid(owner, &actual.semantic())
}

fn policy_free_methods(actual: &TraitDef) -> bool {
    actual.methods.iter().all(|method| {
        method.host_policy.is_none() && method.method_policy == MethodPolicy::default()
    })
}

#[cfg(test)]
mod tests {
    use super::{comparison_trait_shape_valid, future_shape_valid};
    use crate::declarations::{
        FnDecl, TraitDef, TypeDef, TypeDefKind,
        callable::{CallableImplementation, MethodPolicy},
        host::HostCallPolicy,
        native::NativeStorageLayout,
        reference::ReferenceAccess,
    };
    use kagari_types::{
        declaration::{FnSignatureCore, Param},
        language::{Protocol, binding, comparison, schema},
        scalar::BuiltinType,
        ty::{GenericParam, Ty},
    };

    #[test]
    fn comparison_policy_cannot_hide_in_semantic_projection() {
        let owner = Protocol::PartialEq.definition();
        let this = Ty::SelfType(owner.clone());
        let mut actual = TraitDef {
            name: "PartialEq".into(),
            supertraits: vec![],
            generic_params: vec![],
            bounds: vec![],
            methods: vec![FnDecl {
                host_policy: None,
                method_policy: MethodPolicy::default(),
                implementation: CallableImplementation::Required,
                signature: FnSignatureCore {
                    name: "eq".into(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: ["self", "other"]
                        .into_iter()
                        .map(|name| Param {
                            name: name.into(),
                            ty: this.clone(),
                            mutable: false,
                        })
                        .collect(),
                    return_type: Ty::Builtin(BuiltinType::Bool),
                },
            }],
            associated_types: vec![],
            associated_consts: vec![],
            conversion_adapter: None,
        };
        assert!(comparison_trait_shape_valid(&owner, &actual));
        let semantic = actual.semantic();
        actual.methods[0].method_policy.receiver_access = Some(ReferenceAccess::Shared);
        assert!(!comparison_trait_shape_valid(&owner, &actual));
        actual.methods[0].method_policy = MethodPolicy::default();
        actual.methods[0].host_policy = Some(HostCallPolicy {
            passing: vec![],
            effects: Default::default(),
        });
        assert!(!comparison_trait_shape_valid(&owner, &actual));
        assert_eq!(actual.semantic(), semantic);
        assert!(comparison::trait_shape_valid(&owner, &semantic));
    }

    #[test]
    fn future_requires_the_executable_layout_not_just_the_semantic_shape() {
        let owner = binding::future_declaration();
        let mut actual = TypeDef {
            name: "Future".into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Future),
            generic_params: vec![GenericParam {
                owner: (&owner).into(),
                position: 0,
            }],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        };
        assert!(future_shape_valid(&owner, &actual));
        actual.kind = TypeDefKind::NativeStorage(NativeStorageLayout::Opaque);
        assert!(schema::future_shape_valid(&owner, &actual.semantic()));
        assert!(!future_shape_valid(&owner, &actual));
    }
}
