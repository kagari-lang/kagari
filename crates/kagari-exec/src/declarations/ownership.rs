//! Receiver constructor owners admitted by executable declarations.

use crate::declarations::{TypeDef, TypeDefKind};
use kagari_base::identity::ModuleIdentity;
use kagari_types::{
    declaration::DeclarationError, language::constructors::NativeTypeConstructor,
    ownership::receiver_owner, ty::Ty,
};
use std::collections::BTreeMap;

/// Constructor ownership is supplied by declarations, independent of API names.
#[derive(Debug, Clone, Default)]
pub struct ReceiverOwners {
    constructors: BTreeMap<NativeTypeConstructor, ModuleIdentity>,
}

impl ReceiverOwners {
    pub fn from_types<'a>(
        types: impl IntoIterator<Item = (&'a ModuleIdentity, &'a TypeDef)>,
    ) -> Result<Self, DeclarationError> {
        let mut owners = Self::default();
        for (module, declaration) in types {
            let TypeDefKind::Native(constructor) = declaration.kind else {
                continue;
            };
            if NativeTypeConstructor::reserved_name(module, &declaration.name) != Some(constructor)
                || !constructor.shape_valid(declaration.shape())
            {
                return Err(DeclarationError(
                    "invalid native constructor declaration".into(),
                ));
            }
            if owners
                .constructors
                .insert(constructor, module.clone())
                .is_some_and(|previous| previous != *module)
            {
                return Err(DeclarationError(
                    "native constructor has multiple defining modules".into(),
                ));
            }
        }
        Ok(owners)
    }

    /// Inspect the nominal owner or look up the declared constructor family.
    /// Callers must establish membership of nominal declarations separately.
    pub fn owner(&self, ty: &Ty) -> Option<ModuleIdentity> {
        receiver_owner(ty, |kind| self.constructors.get(&kind).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
    use kagari_types::{
        language::Protocol,
        range::RangeKind,
        scalar::BuiltinType,
        ty::{GenericBound, GenericParam, NominalTy},
    };

    #[test]
    fn native_family_ownership_comes_from_validated_bindings() {
        let constructor = NativeTypeConstructor::Range(RangeKind::Exclusive);
        let id = constructor.declaration();
        let owner = id.module().clone();
        let receiver = Ty::range(
            Box::new(Ty::builtin(BuiltinType::I32)),
            RangeKind::Exclusive,
        );
        let mut definition = TypeDef {
            name: id.name().unwrap().into(),
            kind: TypeDefKind::Native(constructor),
            generic_params: vec![GenericParam {
                owner: id.into(),
                position: 0,
            }],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        };
        assert_eq!(ReceiverOwners::default().owner(&receiver), None);
        let owners = ReceiverOwners::from_types([(&owner, &definition)]).unwrap();
        assert_eq!(owners.owner(&receiver), Some(owner.clone()));
        let foreign = ModuleIdentity::single_file("foreign.kgr");
        assert_eq!(
            ReceiverOwners::from_types([(&foreign, &definition)])
                .unwrap_err()
                .0,
            "invalid native constructor declaration"
        );
        definition.bounds.push(GenericBound {
            ty: definition.generic_params[0].as_type(),
            constraints: vec![NominalTy {
                declaration: Protocol::PartialEq.definition(),
                arguments: vec![],
                associated_types: BTreeMap::new(),
            }],
        });
        assert_eq!(
            ReceiverOwners::from_types([(&owner, &definition)])
                .unwrap_err()
                .0,
            "invalid native constructor declaration"
        );
        definition.bounds.clear();
        definition.generic_params.clear();
        assert_eq!(
            ReceiverOwners::from_types([(&owner, &definition)])
                .unwrap_err()
                .0,
            "invalid native constructor declaration"
        );
    }

    #[test]
    fn nominal_receiver_ownership_requires_the_exact_kind() {
        let module = ModuleIdentity::single_file("owner.kgr");
        let root = DefinitionId::root(module.clone()).unwrap();
        let id = root.child(DefinitionKind::Struct, "Value", 0).unwrap();
        let host = root.child(DefinitionKind::HostType, "Value", 0).unwrap();
        let owners = ReceiverOwners::default();
        let receiver = Ty::structure(NominalTy {
            declaration: id.clone(),
            arguments: vec![],
            associated_types: BTreeMap::new(),
        });
        assert_eq!(owners.owner(&receiver), Some(module.clone()));
        assert_eq!(owners.owner(&Ty::host(id)), None);
        assert_eq!(owners.owner(&Ty::host(host)), Some(module));
    }
}
