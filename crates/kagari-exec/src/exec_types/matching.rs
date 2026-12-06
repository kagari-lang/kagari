//! Match a checked executable interface table through shared semantic rules.
use crate::exec_types::InterfaceTable;
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    matching::{ImplementationPattern, match_pattern},
    substitution::{TypeSubstitution, TypeTransformError},
};

pub fn match_implementation<'a>(
    table: &'a InterfaceTable,
    interface: &'a NominalTy,
    receiver: &'a Ty,
    cancel: &CancellationToken,
) -> Result<Option<TypeSubstitution<'a>>, TypeTransformError> {
    let TyKind::Trait(implemented) = table.trait_type.kind() else {
        return Err(TypeTransformError::InvalidContract);
    };
    match_pattern(
        ImplementationPattern {
            parameters: &table.generic_params,
            receiver: &table.for_type,
            interface: implemented,
        },
        interface,
        receiver,
        cancel,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_types::{
        declaration::AssociatedTypeFamily,
        scalar::BuiltinType,
        ty::{GenericParam, matching::projection_output},
    };
    use std::slice;

    fn id(kind: DefinitionKind, name: &str) -> DefinitionId {
        let root = DefinitionId::root(ModuleIdentity::single_file("match.kgr")).unwrap();
        root.child(kind, name, 0).unwrap()
    }

    #[test]
    fn implementation_matching_keeps_repeated_binders_consistent_and_applies_families() {
        let implementation = id(DefinitionKind::Impl, "");
        let interface_id = id(DefinitionKind::Trait, "Read");
        let parameter = GenericParam {
            owner: (&implementation).into(),
            position: 0,
        };
        let family_parameter = GenericParam {
            owner: implementation
                .child(DefinitionKind::AssociatedType, "Item", 0)
                .unwrap()
                .into(),
            position: 0,
        };
        let member = interface_id
            .child(DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        let table = InterfaceTable {
            method_origins: Vec::new(),
            key: implementation.into(),
            name: "Read".into(),
            generic_params: vec![parameter.clone()],
            bounds: vec![],
            methods: vec![],
            associated_consts: vec![],
            for_type: Ty::tuple(vec![parameter.as_type(), parameter.as_type()]),
            trait_type: Ty::interface(NominalTy {
                declaration: interface_id.clone(),
                arguments: vec![parameter.as_type()],
                associated_types: Default::default(),
            }),
            associated_type_families: vec![AssociatedTypeFamily {
                declaration: member.clone(),
                generic_params: vec![family_parameter.clone()],
                bounds: vec![],
                value: Ty::tuple(vec![parameter.as_type(), family_parameter.as_type()]),
            }],
        };
        let integer = Ty::builtin(BuiltinType::I32);
        let boolean = Ty::builtin(BuiltinType::Bool);
        let interface = NominalTy {
            declaration: interface_id,
            arguments: vec![integer.clone()],
            associated_types: Default::default(),
        };
        let cancel = CancellationToken::default();
        let receiver = Ty::tuple(vec![integer.clone(), integer.clone()]);
        assert!(
            match_implementation(&table, &interface, &receiver, &cancel)
                .unwrap()
                .is_some()
        );
        let mismatch = Ty::tuple(vec![integer.clone(), boolean.clone()]);
        assert!(
            match_implementation(&table, &interface, &mismatch, &cancel)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            projection_output(
                ImplementationPattern {
                    parameters: &table.generic_params,
                    receiver: &table.for_type,
                    interface: match (table.trait_type).kind() {
                        TyKind::Trait(value) => value,
                        _ => unreachable!(),
                    },
                },
                &table.associated_type_families,
                &interface,
                &receiver,
                &member,
                slice::from_ref(&boolean),
                &cancel
            )
            .unwrap(),
            Some(Ty::tuple(vec![integer, boolean]))
        );
        cancel.cancel();
        assert!(matches!(
            match_implementation(&table, &interface, &receiver, &cancel),
            Err(TypeTransformError::Cancelled)
        ));
    }
}
