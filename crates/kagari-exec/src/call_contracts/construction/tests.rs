use crate::call_contracts::construction::{
    ConstructionBody, ConstructionStep, closed_constructions,
};
use crate::{
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, substitution::TypeTransformError},
};

#[test]
fn closed_construction_inventory_collects_evidence_and_preserves_limits() {
    let root = DefinitionId::root(ModuleIdentity::single_file("construction.kgr")).unwrap();
    let entry = root.child(DefinitionKind::Function, "main", 0).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "MarkerForBox", 0).unwrap();
    let direct = root
        .child(DefinitionKind::Impl, "MarkerForSlice", 0)
        .unwrap();
    let callee = ConcreteFunctionIdentity {
        generated: None,
        declaration: root.child(DefinitionKind::Function, "erase", 0).unwrap(),
        arguments: vec![Ty::builtin(BuiltinType::I32)],
    };
    let scalar = Ty::builtin(BuiltinType::I32);
    let bodies = [
        ConstructionBody {
            identity: ConcreteFunctionIdentity {
                generated: None,
                declaration: entry,
                arguments: vec![],
            },
            parameters: vec![],
            steps: vec![ConstructionStep::Call {
                body: callee.clone(),
                arguments: vec![],
            }],
        },
        ConstructionBody {
            identity: callee,
            parameters: vec![],
            steps: vec![
                ConstructionStep::Interface(InterfaceTableApplication {
                    key: direct.clone().into(),
                    arguments: vec![scalar.clone()],
                }),
                ConstructionStep::Evidence {
                    operations: vec![],
                    constructions: vec![ConstructionWitness {
                        requirement: ConstructionRequirement {
                            receiver: scalar.clone(),
                            interface: NominalTy {
                                declaration: root
                                    .child(DefinitionKind::Trait, "Marker", 0)
                                    .unwrap(),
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
                    }],
                },
            ],
        },
    ];
    assert_eq!(
        closed_constructions(&bodies, &[], 16, &Default::default()).unwrap(),
        [
            InterfaceTableApplication {
                key: direct.into(),
                arguments: vec![scalar.clone()],
            },
            InterfaceTableApplication {
                key: implementation.into(),
                arguments: vec![scalar],
            },
        ]
    );
    assert_eq!(
        closed_constructions(&bodies, &[], 1, &Default::default()),
        Err(TypeTransformError::LimitExceeded)
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        closed_constructions(&bodies, &[], 16, &cancel),
        Err(TypeTransformError::Cancelled)
    );

    // Distinct importing environments can contribute separate summaries for one Native key.
    let mut repeated = Vec::from(bodies);
    repeated.push(ConstructionBody {
        identity: repeated[1].identity.clone(),
        parameters: vec![],
        steps: vec![],
    });
    assert_eq!(
        closed_constructions(&repeated, &[], 2, &Default::default()),
        Err(TypeTransformError::LimitExceeded)
    );
}
