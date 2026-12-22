use super::ConstructionDemands;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    exec_types::InterfaceTableApplication,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, substitution::TypeTransformError},
};
use std::slice;

#[test]
fn closed_construction_inventory_deduplicates_and_preserves_order_and_cancellation() {
    let root = DefinitionId::root(ModuleIdentity::single_file("construction.kgr")).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "MarkerForBox", 0).unwrap();
    let direct = root
        .child(DefinitionKind::Impl, "MarkerForSlice", 0)
        .unwrap();
    let scalar = Ty::builtin(BuiltinType::I32);
    let nested = ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: scalar.clone(),
            interface: NominalTy {
                declaration: root.child(DefinitionKind::Trait, "Marker", 0).unwrap(),
                arguments: vec![],
                associated_types: Default::default(),
            },
        },
        selection: ConstructionSelection::Declared {
            implementation: InterfaceTableApplication {
                key: implementation.clone().into(),
                arguments: vec![scalar.clone()],
            },
            operations: vec![],
            constructions: vec![],
        },
    };
    let expected = [
        InterfaceTableApplication {
            key: direct.into(),
            arguments: vec![scalar.clone()],
        },
        InterfaceTableApplication {
            key: implementation.into(),
            arguments: vec![scalar],
        },
    ];
    let mut demands = ConstructionDemands::default();
    let cancel = CancellationToken::default();
    demands.declared(&expected[0], &[], &[], &cancel).unwrap();
    demands
        .declared(&expected[0], &[], slice::from_ref(&nested), &cancel)
        .unwrap();
    assert!(demands.instances().eq(&expected));
    cancel.cancel();
    assert_eq!(
        demands.declared(&expected[0], &[], &[nested], &cancel),
        Err(TypeTransformError::Cancelled)
    );
}
