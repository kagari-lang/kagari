use crate::call_contracts::construction::{
    ConstructionBody, ConstructionStep, closed_constructions,
};
use crate::declarations::{
    FnDecl, TraitDef,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::{
    call_contracts::{
        construction::{
            evidence::{ConstructionRequirement, ConstructionSelection, ConstructionWitness},
            requirements::required_constructions,
        },
        witness::required_operations,
    },
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, InterfaceTableApplication,
        bridges::InterfaceTableKey,
        proofs::{ProofCatalog, implementation::Implementation},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};
use std::slice;

struct Fixture {
    marker: DefinitionId,
    contract: TraitDef,
    parameter: GenericParam,
}

impl Fixture {
    fn new() -> Self {
        let root = DefinitionId::root(ModuleIdentity::single_file("construction.kgr")).unwrap();
        let marker = root.child(DefinitionKind::Trait, "Marker", 0).unwrap();
        let owner = root.child(DefinitionKind::Function, "erase", 0).unwrap();
        Self {
            marker,
            parameter: GenericParam {
                owner: owner.into(),
                position: 0,
            },
            contract: TraitDef {
                name: "Marker".into(),
                conversion_adapter: None,
                generic_params: vec![],
                bounds: vec![],
                supertraits: vec![],
                associated_types: vec![],
                associated_consts: vec![],
                methods: vec![],
            },
        }
    }

    fn catalog(&self) -> ProofCatalog<'_> {
        ProofCatalog::new(
            vec![],
            [],
            [(self.marker.clone(), &self.contract)],
            [],
            &Default::default(),
        )
        .unwrap()
    }

    fn interface(&self) -> NominalTy {
        NominalTy {
            declaration: self.marker.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        }
    }

    fn bound(&self) -> GenericBound {
        GenericBound {
            ty: self.parameter.as_type(),
            constraints: vec![self.interface()],
        }
    }
}

#[test]
fn methodless_construction_requires_exact_selected_evidence() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::default();
    let lookup = |id: &DefinitionId| (*id == fixture.marker).then_some(&fixture.contract);
    let bounds = [fixture.bound()];
    let parameters = slice::from_ref(&fixture.parameter);
    assert!(
        required_operations(&bounds, &lookup, &cancel)
            .unwrap()
            .is_empty()
    );
    let requirements =
        required_constructions(&bounds, parameters, &fixture.catalog(), &cancel).unwrap();
    assert_eq!(
        requirements,
        [ConstructionRequirement {
            receiver: fixture.parameter.as_type(),
            interface: fixture.interface()
        }]
    );
    let root = DefinitionId::root(ModuleIdentity::single_file("construction.kgr")).unwrap();
    let declaration = root.child(DefinitionKind::Impl, "MarkerForI32", 0).unwrap();
    let table = InterfaceTable {
        method_origins: Vec::new(),
        key: declaration.clone().into(),
        name: "MarkerForI32".into(),
        generic_params: vec![],
        bounds: vec![],
        trait_type: Ty::interface(fixture.interface()),
        for_type: Ty::builtin(BuiltinType::I32),
        methods: vec![],
        associated_consts: vec![],
        associated_type_families: vec![],
    };
    let catalog = ProofCatalog::new(
        vec![Implementation::Interface(&table)],
        [],
        [(fixture.marker.clone(), &fixture.contract)],
        [],
        &cancel,
    )
    .unwrap();
    let mut substitution = TypeSubstitution::default();
    substitution.bind(&fixture.parameter.owner, 0, &table.for_type);
    let mut selected = ConstructionWitness {
        requirement: requirements[0].apply(&substitution, &cancel).unwrap(),
        selection: ConstructionSelection::Declared {
            implementation: InterfaceTableApplication {
                key: declaration.into(),
                arguments: vec![],
            },
            operations: vec![],
            constructions: vec![],
        },
    };
    assert!(selected.valid(&catalog, &[], &[], &cancel).unwrap());
    // Verify the exact bridge route with and without independent Hash evidence.
    // A structurally valid bridge for f64 must not be its own evidence.
    let mut hash = fixture.interface();
    hash.declaration = Protocol::Hash.definition();
    let contract = TraitDef {
        name: "Hash".into(),
        ..fixture.contract.clone()
    };
    for (builtin, expected) in [(BuiltinType::I32, true), (BuiltinType::F64, false)] {
        let receiver = Ty::builtin(builtin);
        let key =
            InterfaceTableKey::intrinsic(root.module().clone(), receiver.clone(), hash.clone());
        assert!(key.valid());
        let bridge = InterfaceTable {
            key: key.clone(),
            for_type: receiver.clone(),
            trait_type: Ty::interface(hash.clone()),
            ..table.clone()
        };
        let bridge_catalog = ProofCatalog::new(
            vec![Implementation::Interface(&bridge)],
            [],
            [(hash.declaration.clone(), &contract)],
            [],
            &cancel,
        )
        .unwrap();
        let witness = ConstructionWitness {
            requirement: ConstructionRequirement {
                receiver: receiver.clone(),
                interface: hash.clone(),
            },
            selection: ConstructionSelection::Declared {
                implementation: InterfaceTableApplication {
                    key,
                    arguments: vec![],
                },
                operations: vec![],
                constructions: vec![],
            },
        };
        assert_eq!(
            bridge_catalog
                .constraints_hold(&receiver, slice::from_ref(&hash), &[], &cancel)
                .unwrap(),
            expected
        );
        assert_eq!(
            witness.valid(&bridge_catalog, &[], &[], &cancel).unwrap(),
            expected
        );
        if !expected {
            let assumed = GenericBound {
                ty: receiver,
                constraints: vec![hash.clone()],
            };
            assert!(
                !witness
                    .valid(&bridge_catalog, &[], &[assumed], &cancel)
                    .unwrap()
            );
        }
    }
    selected.requirement.receiver = Ty::builtin(BuiltinType::Bool);
    assert!(!selected.valid(&catalog, &[], &[], &cancel).unwrap());
    selected.requirement.receiver = table.for_type.clone();
    if let ConstructionSelection::Declared { implementation, .. } = &mut selected.selection {
        implementation.key = root
            .child(DefinitionKind::Impl, "Missing", 0)
            .unwrap()
            .into();
    }
    assert!(!selected.valid(&catalog, &[], &[], &cancel).unwrap());
}

#[test]
fn construction_capabilities_preserve_outputs_and_skip_static_only_traits() {
    let mut fixture = Fixture::new();
    let output = fixture
        .marker
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    fixture.contract.associated_types.push(AssociatedTypeDef {
        declaration: output.clone(),
        parameter_bounds: vec![],
        generic_params: vec![],
        bounds: vec![],
    });
    let cancel = CancellationToken::default();
    let requirements = required_constructions(
        &[fixture.bound()],
        slice::from_ref(&fixture.parameter),
        &fixture.catalog(),
        &cancel,
    )
    .unwrap();
    assert_eq!(requirements.len(), 1);
    assert_eq!(
        requirements[0].interface.associated_types[&output],
        Ty::new(TyKind::Projection {
            receiver: Box::new(fixture.parameter.as_type()),
            interface: Box::new(fixture.interface()),
            member: output.clone(),
            arguments: vec![],
        })
    );
    let mut bound = fixture.bound();
    bound.constraints[0]
        .associated_types
        .insert(output.clone(), Ty::builtin(BuiltinType::I32));
    let requirements = required_constructions(
        slice::from_ref(&bound),
        slice::from_ref(&fixture.parameter),
        &fixture.catalog(),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        requirements[0].interface.associated_types[&output],
        Ty::builtin(BuiltinType::I32)
    );
    fixture
        .marker
        .child(DefinitionKind::Method, "copy", 0)
        .unwrap();
    fixture.contract.methods.push(FnDecl {
        host_policy: None,
        implementation: CallableImplementation::Required,
        method_policy: MethodPolicy::default(),
        signature: FnSignatureCore {
            name: "copy".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                ty: Ty::self_type(fixture.marker.clone()),
                mutable: false,
            }],
            return_type: Ty::self_type(fixture.marker.clone()),
        },
    });
    assert!(
        required_constructions(
            slice::from_ref(&bound),
            slice::from_ref(&fixture.parameter),
            &fixture.catalog(),
            &cancel
        )
        .unwrap()
        .is_empty()
    );
    fixture.contract.methods[0].signature.params.clear();
    assert!(
        required_constructions(
            &[bound],
            slice::from_ref(&fixture.parameter),
            &fixture.catalog(),
            &cancel
        )
        .unwrap()
        .is_empty()
    );
    cancel.cancel();
    assert_eq!(
        required_constructions(&[], &[], &fixture.catalog(), &cancel),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn construction_capabilities_include_parents_and_immediate_associated_bounds() {
    let fixture = Fixture::new();
    let root = DefinitionId::root(ModuleIdentity::single_file("construction.kgr")).unwrap();
    let owner = root.child(DefinitionKind::Trait, "Container", 0).unwrap();
    let member = owner
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let child = TraitDef {
        name: "Container".into(),
        supertraits: vec![fixture.interface()],
        associated_types: vec![AssociatedTypeDef {
            declaration: member.clone(),
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: vec![fixture.interface()],
        }],
        ..fixture.contract.clone()
    };
    let application = NominalTy {
        declaration: owner.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let mut bounds = vec![
        GenericBound {
            ty: fixture.parameter.as_type(),
            constraints: vec![application.clone()],
        },
        fixture.bound(),
    ];
    let cancel = CancellationToken::default();
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(fixture.marker.clone(), &fixture.contract), (owner, &child)],
        [],
        &cancel,
    )
    .unwrap();
    let requirements = required_constructions(
        &bounds,
        slice::from_ref(&fixture.parameter),
        &catalog,
        &cancel,
    )
    .unwrap();
    assert_eq!(requirements.len(), 3);
    assert!(requirements.contains(&ConstructionRequirement {
        receiver: Ty::new(TyKind::Projection {
            receiver: Box::new(fixture.parameter.as_type()),
            interface: Box::new(application),
            member: member.clone(),
            arguments: vec![]
        }),
        interface: fixture.interface()
    }));
    let mut identity = bounds[0].constraints[0].clone();
    identity.associated_types.insert(
        member.clone(),
        Ty::new(TyKind::Projection {
            receiver: Box::new(fixture.parameter.as_type()),
            interface: Box::new(bounds[0].constraints[0].clone()),
            member,
            arguments: vec![],
        }),
    );
    bounds[0].constraints[0] = identity;
    assert_eq!(
        required_constructions(
            &bounds,
            slice::from_ref(&fixture.parameter),
            &catalog,
            &cancel
        )
        .unwrap(),
        requirements
    );
    bounds.reverse();
    assert_eq!(
        required_constructions(
            &bounds,
            slice::from_ref(&fixture.parameter),
            &catalog,
            &cancel
        )
        .unwrap(),
        requirements
    );
}

#[test]
fn closed_construction_inventory_collects_evidence_and_preserves_limits() {
    let fixture = Fixture::new();
    let root = DefinitionId::root(ModuleIdentity::single_file("construction.kgr")).unwrap();
    let entry = root.child(DefinitionKind::Function, "main", 0).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "MarkerForBox", 0).unwrap();
    let direct = root
        .child(DefinitionKind::Impl, "MarkerForSlice", 0)
        .unwrap();
    let callee = ConcreteFunctionIdentity {
        generated: None,
        declaration: fixture.parameter.owner.authored().unwrap().clone(),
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
                            interface: fixture.interface(),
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
