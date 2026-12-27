//! Receiver constructor owners admitted by executable declarations.

use crate::declarations::{TypeDef, TypeDefKind};
use kagari_base::identity::ModuleIdentity;
use kagari_types::{
    declaration::DeclarationError, language::constructors::NativeTypeConstructor,
    ownership::receiver_owner, ty::Ty,
};

/// String has no nominal ID in a receiver type. Only its validated declaration
/// supplies an owner; nominal receivers carry their own identities.
#[derive(Debug, Clone, Default)]
pub struct ReceiverOwners {
    string: Option<ModuleIdentity>,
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
            owners.string = Some(module.clone());
        }
        Ok(owners)
    }

    /// Inspect the nominal owner or look up the declared constructor family.
    /// Callers must establish membership of nominal declarations separately.
    pub fn owner(&self, ty: &Ty) -> Option<ModuleIdentity> {
        receiver_owner(ty, |NativeTypeConstructor::String| self.string.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
    use kagari_types::{
        language::Protocol,
        scalar::BuiltinType,
        ty::{GenericBound, GenericParam, NominalTy},
    };

    #[test]
    fn string_ownership_requires_a_validated_binding() {
        let constructor = NativeTypeConstructor::String;
        let id = constructor.declaration();
        let owner = id.module().clone();
        let receiver = Ty::builtin(BuiltinType::String);
        let mut definition = TypeDef {
            name: id.name().unwrap().into(),
            kind: TypeDefKind::Native(constructor),
            generic_params: vec![],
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
            ty: receiver,
            constraints: vec![NominalTy {
                declaration: Protocol::PartialEq.definition(),
                arguments: vec![],
                associated_types: Default::default(),
            }],
        });
        assert_eq!(
            ReceiverOwners::from_types([(&owner, &definition)])
                .unwrap_err()
                .0,
            "invalid native constructor declaration"
        );
        definition.bounds.clear();
        definition.generic_params.push(GenericParam {
            owner: id.into(),
            position: 0,
        });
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
            associated_types: Default::default(),
        });
        assert_eq!(owners.owner(&receiver), Some(module.clone()));
        assert_eq!(owners.owner(&Ty::host(id)), None);
        assert_eq!(owners.owner(&Ty::host(host)), Some(module));
    }
}
