use crate::declarations::{
    FnDecl, TraitDef,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::{
    call_contracts::{
        construction::evidence::{
            ConstructionRequirement, ConstructionSelection, ConstructionWitness,
        },
        witness::operations_valid,
    },
    exec_types::{InterfaceTable, InterfaceTableApplication, proofs::ProofCatalog},
    native_import::callables::NativeCallableApplication,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind, substitution::TypeTransformError},
};

struct Fixture {
    read: DefinitionId,
    view: DefinitionId,
    output: DefinitionId,
    read_contract: TraitDef,
    view_contract: TraitDef,
    selected: InterfaceTable,
    leaf: InterfaceTable,
}

fn nominal(declaration: DefinitionId) -> NominalTy {
    NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    }
}

fn scalar() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

fn contract(name: &str) -> TraitDef {
    TraitDef {
        name: name.into(),
        conversion_adapter: None,
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        methods: vec![],
    }
}

impl Fixture {
    fn new() -> Self {
        let root = DefinitionId::root(ModuleIdentity::single_file("derivation.kgr")).unwrap();
        let id = |kind, name| root.child(kind, name, 0).unwrap();
        let read = id(DefinitionKind::Trait, "Read");
        let view = id(DefinitionKind::Trait, "View");
        let output = view
            .child(DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        let selected_id = id(DefinitionKind::Impl, "ViewForTuple");
        let leaf_id = id(DefinitionKind::Impl, "ReadForI32");

        let applied = GenericParam {
            owner: (&selected_id).into(),
            position: 0,
        };
        read.child(DefinitionKind::Method, "read", 0).unwrap();
        leaf_id.child(DefinitionKind::Method, "read", 0).unwrap();
        let method = FnDecl {
            host_policy: None,
            implementation: CallableImplementation::Required,
            method_policy: MethodPolicy::default(),
            signature: FnSignatureCore {
                name: "read".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "self".into(),
                    ty: Ty::self_type(read.clone()),
                    mutable: false,
                }],
                return_type: Ty::builtin(BuiltinType::Bool),
            },
        };
        let mut read_contract = contract("Read");
        read_contract.methods.push(method.clone());
        let mut view_contract = contract("View");
        view_contract.associated_types.push(AssociatedTypeDef {
            declaration: output.clone(),
            parameter_bounds: vec![],
            generic_params: vec![],
            bounds: vec![],
        });
        let mut interface = nominal(view.clone());
        interface
            .associated_types
            .insert(output.clone(), applied.as_type());
        let selected = InterfaceTable {
            method_origins: Vec::new(),
            key: selected_id.into(),
            name: "ViewForTuple".into(),
            generic_params: vec![applied.clone()],
            bounds: vec![GenericBound {
                ty: applied.as_type(),
                constraints: vec![nominal(read.clone())],
            }],
            trait_type: Ty::interface(interface),
            for_type: Ty::tuple(vec![applied.as_type()]),
            methods: vec![],
            associated_consts: vec![],
            associated_type_families: vec![],
        };
        let leaf = InterfaceTable {
            method_origins: Vec::new(),
            key: leaf_id.into(),
            name: "ReadForI32".into(),
            generic_params: vec![],
            bounds: vec![],
            trait_type: Ty::interface(nominal(read.clone())),
            for_type: scalar(),
            methods: vec![FnDecl {
                implementation: CallableImplementation::Script,
                signature: FnSignatureCore {
                    params: vec![Param {
                        name: "self".into(),
                        ty: scalar(),
                        mutable: false,
                    }],
                    ..method.signature
                },
                ..method
            }],
            associated_consts: vec![],
            associated_type_families: vec![],
        };
        Self {
            read,
            view,
            output,
            read_contract,
            view_contract,
            selected,
            leaf,
        }
    }

    fn catalog<'a>(&'a self, tables: Vec<&'a InterfaceTable>) -> ProofCatalog<'a> {
        ProofCatalog::new(
            tables,
            [],
            [
                (self.read.clone(), &self.read_contract),
                (self.view.clone(), &self.view_contract),
            ],
            [],
            &Default::default(),
        )
        .unwrap()
    }

    fn request(&self, argument: Ty) -> (ConstructionRequirement, InterfaceTableApplication) {
        let mut interface = nominal(self.view.clone());
        interface
            .associated_types
            .insert(self.output.clone(), argument.clone());
        (
            ConstructionRequirement {
                receiver: Ty::tuple(vec![argument.clone()]),
                interface,
            },
            InterfaceTableApplication {
                key: self.selected.key.clone(),
                arguments: vec![argument],
            },
        )
    }
}

impl Fixture {
    fn operation(&self, receiver: Ty) -> NativeCallableRequirement {
        NativeCallableRequirement {
            receiver,
            interface: nominal(self.read.clone()),
            member: self
                .read
                .child(DefinitionKind::Method, "read", 0)
                .ok()
                .unwrap(),
            arguments: vec![],
        }
    }

    fn witness(
        &self,
        argument: Ty,
        operations: Vec<NativeCallableApplication>,
        constructions: Vec<ConstructionWitness>,
    ) -> ConstructionWitness {
        let (requirement, implementation) = self.request(argument);
        ConstructionWitness {
            requirement,
            selection: ConstructionSelection::Declared {
                implementation,
                operations,
                constructions,
            },
        }
    }

    fn concrete(&self) -> ConstructionWitness {
        let catalog = self.catalog(vec![&self.selected, &self.leaf]);
        let operation = catalog
            .select_callable(&self.operation(scalar()), &Default::default())
            .unwrap()
            .unwrap();
        self.witness(
            scalar(),
            vec![operation],
            vec![ConstructionWitness {
                requirement: ConstructionRequirement {
                    receiver: scalar(),
                    interface: nominal(self.read.clone()),
                },
                selection: ConstructionSelection::Declared {
                    implementation: InterfaceTableApplication {
                        key: self.leaf.key.clone(),
                        arguments: vec![],
                    },
                    operations: vec![],
                    constructions: vec![],
                },
            }],
        )
    }
}

#[test]
fn selected_construction_requires_both_member_and_construction_evidence() {
    let fixture = Fixture::new();
    let catalog = fixture.catalog(vec![&fixture.selected, &fixture.leaf]);
    let cancel = CancellationToken::default();
    let witness = fixture.concrete();
    assert!(witness.valid(&catalog, &[], &[], &cancel).unwrap());
    for missing_operation in [false, true] {
        let mut incomplete = witness.clone();
        let ConstructionSelection::Declared {
            operations,
            constructions,
            ..
        } = &mut incomplete.selection
        else {
            unreachable!()
        };
        if missing_operation {
            operations.clear();
        } else {
            constructions.clear();
        }
        assert!(!incomplete.valid(&catalog, &[], &[], &cancel).unwrap());
    }
    assert!(
        !witness
            .valid(&fixture.catalog(vec![&fixture.selected]), &[], &[], &cancel)
            .unwrap()
    );
}

#[test]
fn boxed_bound_uses_its_existing_view_and_rejects_unrelated_fixed_targets() {
    let fixture = Fixture::new();
    let catalog = fixture.catalog(vec![&fixture.selected, &fixture.leaf]);
    let cancel = CancellationToken::default();
    let interface = nominal(fixture.read.clone());
    let receiver = Ty::interface(interface.clone());
    let view = ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: receiver.clone(),
            interface,
        },
        selection: ConstructionSelection::Interface,
    };
    let witness = fixture.witness(receiver.clone(), vec![], vec![view.clone()]);
    assert!(witness.valid(&catalog, &[], &[], &cancel).unwrap());
    let missing = fixture.witness(receiver.clone(), vec![], vec![]);
    assert!(!missing.valid(&catalog, &[], &[], &cancel).unwrap());
    let fixed = catalog
        .select_callable(&fixture.operation(scalar()), &cancel)
        .unwrap()
        .unwrap();
    let forged = fixture.witness(receiver, vec![fixed], vec![view]);
    assert!(!forged.valid(&catalog, &[], &[], &cancel).unwrap());
}

#[test]
fn wrong_selected_application_receiver_and_associated_outputs_fail_closed() {
    let fixture = Fixture::new();
    let catalog = fixture.catalog(vec![&fixture.selected, &fixture.leaf]);
    let cancel = CancellationToken::default();
    for change in 0..4 {
        let mut witness = fixture.concrete();
        let ConstructionSelection::Declared { implementation, .. } = &mut witness.selection else {
            unreachable!()
        };
        match change {
            0 => implementation.key = fixture.leaf.key.clone(),
            1 => implementation.arguments.clear(),
            2 => {
                witness
                    .requirement
                    .interface
                    .associated_types
                    .insert(fixture.output.clone(), Ty::builtin(BuiltinType::Bool));
            }
            _ => witness.requirement.receiver = scalar(),
        }
        assert!(!witness.valid(&catalog, &[], &[], &cancel).unwrap());
    }
}

#[test]
fn normalized_outputs_and_inherited_views_preserve_the_selected_application() {
    let mut fixture = Fixture::new();
    let root = DefinitionId::root(ModuleIdentity::single_file("derivation.kgr")).unwrap();
    let parent = root.child(DefinitionKind::Trait, "Parent", 0).unwrap();
    let parent_contract = contract("Parent");
    fixture
        .view_contract
        .supertraits
        .push(nominal(parent.clone()));
    let catalog = ProofCatalog::new(
        vec![&fixture.selected, &fixture.leaf],
        [],
        [
            (fixture.read.clone(), &fixture.read_contract),
            (fixture.view.clone(), &fixture.view_contract),
            (parent.clone(), &parent_contract),
        ],
        [],
        &Default::default(),
    )
    .unwrap();
    let mut witness = fixture.concrete();
    let projection = Ty::new(TyKind::Projection {
        receiver: Box::new(witness.requirement.receiver.clone()),
        interface: Box::new(nominal(fixture.view.clone())),
        member: fixture.output.clone(),
        arguments: vec![],
    });
    let bounds = [scalar(), projection.clone()].map(|ty| GenericBound {
        ty,
        constraints: vec![nominal(fixture.read.clone())],
    });
    let ConstructionSelection::Declared { operations, .. } = &witness.selection else {
        unreachable!()
    };
    let cancel = CancellationToken::default();
    assert!(operations_valid(operations, &[], &bounds, &catalog, &cancel).unwrap());
    let duplicate = vec![operations[0].clone(); 2];
    assert!(!operations_valid(&duplicate, &[], &bounds, &catalog, &cancel).unwrap());

    witness.requirement.receiver = Ty::tuple(vec![projection.clone()]);
    witness
        .requirement
        .interface
        .associated_types
        .insert(fixture.output.clone(), projection);
    witness.requirement = witness
        .requirement
        .normalize(&catalog, &Default::default())
        .unwrap();
    assert_eq!(witness.requirement, fixture.request(scalar()).0);
    assert!(
        witness
            .valid(&catalog, &[], &[], &Default::default())
            .unwrap()
    );
    witness.requirement = fixture.request(scalar()).0;
    witness.requirement.interface = nominal(parent);
    assert!(
        witness
            .valid(&catalog, &[], &[], &Default::default())
            .unwrap()
    );
}

#[test]
fn supplied_construction_tree_is_bounded_and_cancellation_is_preserved() {
    let fixture = Fixture::new();
    let catalog = fixture.catalog(vec![&fixture.selected, &fixture.leaf]);
    let mut witness = fixture.concrete();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        witness.valid(&catalog, &[], &[], &cancel),
        Err(TypeTransformError::Cancelled)
    );
    let ConstructionSelection::Declared { operations, .. } = &mut witness.selection else {
        unreachable!()
    };
    *operations = vec![operations[0].clone(); 4097];
    assert!(!witness.structurally_valid(&[], &Default::default()));
}
