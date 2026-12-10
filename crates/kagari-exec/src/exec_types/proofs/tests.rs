use super::*;
use crate::declarations::{
    FnDecl, callable::CallableImplementation, module::ImplDecl, ownership::ReceiverOwners,
};
use crate::{
    effects::EffectSet,
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTable, bridges::ProtocolHelper,
    },
    layout::EnumVariantLayout,
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
    protocol_exec::primitive as intrinsic,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    callable::Signature,
    declaration::{AssociatedTypeDef, AssociatedTypeFamily, FnSignatureCore, Param},
    language::{Protocol, binding, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{GenericParam, Ty, TyKind},
};
use std::iter;

fn id(kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::single_file("proof.kgr")).unwrap();
    root.child(kind, name, 0).unwrap()
}

fn nominal(id: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration: id,
        arguments,
        associated_types: BTreeMap::new(),
    }
}

fn wrapper_layout(payload: Ty) -> EnumLayout {
    let declaration = binding::option_declaration().clone();
    EnumLayout {
        declaration: declaration.clone(),
        arguments: vec![payload.clone()],
        variants: vec![
            EnumVariantLayout {
                reports_failure: false,
                shape: Default::default(),
                declaration: declaration
                    .child(DefinitionKind::Variant, "Some", 0)
                    .unwrap(),
                payload: vec![payload],
            },
            EnumVariantLayout {
                reports_failure: false,
                shape: Default::default(),
                declaration: declaration
                    .child(DefinitionKind::Variant, "None", 0)
                    .unwrap(),
                payload: vec![],
            },
        ],
    }
}

fn scalar() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

fn table(name: &str, interface: NominalTy, receiver: Ty) -> InterfaceTable {
    InterfaceTable {
        method_origins: Vec::new(),
        key: id(DefinitionKind::Impl, name).into(),
        name: name.into(),
        generic_params: vec![],
        bounds: vec![],
        trait_type: Ty::interface(interface),
        for_type: receiver,
        methods: vec![],
        associated_consts: vec![],
        associated_type_families: vec![],
    }
}

fn bound(ty: Ty, required: NominalTy) -> GenericBound {
    GenericBound {
        ty,
        constraints: vec![required],
    }
}

#[test]
fn character_proofs_preserve_non_numeric_domain_and_declared_conversions() {
    let cancel = CancellationToken::default();
    let character = Ty::builtin(BuiltinType::Char);
    let integer = Ty::builtin(BuiltinType::U32);
    let from_char = intrinsic::applied(Protocol::From, vec![character.clone()]).unwrap();
    let try_from_integer = nominal(id(DefinitionKind::Trait, "TryFrom"), vec![integer.clone()]);
    let conversions = [
        table("char_to_u32", from_char.clone(), integer.clone()),
        table(
            "char_to_string",
            from_char.clone(),
            Ty::builtin(BuiltinType::String),
        ),
        table("u32_to_char", try_from_integer.clone(), character.clone()),
    ];
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    for protocol in [
        Protocol::PartialEq,
        Protocol::Eq,
        Protocol::PartialOrd,
        Protocol::Ord,
        Protocol::Hash,
        Protocol::Display,
        Protocol::Debug,
    ] {
        let interface = intrinsic::applied(protocol, vec![]).unwrap();
        assert!(
            catalog.holds(&interface, &character, &[], &cancel).unwrap(),
            "{protocol:?}"
        );
    }
    for (protocol, arguments) in [
        (Protocol::Add, vec![character.clone()]),
        (Protocol::BitAnd, vec![character.clone()]),
        (Protocol::Shl, vec![integer.clone()]),
        (Protocol::Neg, vec![]),
        (Protocol::Not, vec![]),
    ] {
        let interface = intrinsic::applied(protocol, arguments).unwrap();
        assert!(!catalog.holds(&interface, &character, &[], &cancel).unwrap());
    }
    assert!(!catalog.holds(&from_char, &integer, &[], &cancel).unwrap());
    assert!(
        !catalog
            .holds(&try_from_integer, &character, &[], &cancel)
            .unwrap()
    );
    let catalog = ProofCatalog::new(
        conversions.iter().map(Into::into).collect(),
        [],
        [],
        [],
        &cancel,
    )
    .unwrap();
    assert!(catalog.holds(&from_char, &integer, &[], &cancel).unwrap());
    assert!(
        catalog
            .holds(&from_char, &Ty::builtin(BuiltinType::String), &[], &cancel)
            .unwrap()
    );
    assert!(
        catalog
            .holds(&try_from_integer, &character, &[], &cancel)
            .unwrap()
    );
    assert!(
        ReceiverOwners::default()
            .owner(&character)
            .unwrap()
            .path_eq(&["char"])
    );
}

#[test]
fn scalar_aggregation_is_not_a_source_free_intrinsic_proof() {
    let cancel = CancellationToken::default();
    let interfaces =
        ["Sum", "Product"].map(|name| nominal(id(DefinitionKind::Trait, name), vec![scalar()]));
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    for interface in interfaces {
        assert!(
            intrinsic::requirements(&interface, &scalar(), &cancel)
                .unwrap()
                .is_none()
        );
        assert!(!catalog.holds(&interface, &scalar(), &[], &cancel).unwrap());
    }
}

#[test]
fn linked_proofs_discharge_generic_bounds_and_reject_ambiguity_and_cycles() {
    let cancel = CancellationToken::default();
    let marker = nominal(id(DefinitionKind::Trait, "Marker"), vec![]);
    let mut generic = table("generic", marker.clone(), scalar());
    let parameter = GenericParam {
        owner: generic.key.authored().unwrap().into(),
        position: 0,
    };
    generic.for_type = Ty::array(Box::new(parameter.as_type()));
    generic.generic_params.push(parameter.clone());
    generic.bounds.push(bound(
        parameter.as_type(),
        intrinsic::applied(Protocol::Eq, vec![]).unwrap(),
    ));
    let query = |item| Ty::array(Box::new(item));
    let catalog = ProofCatalog::new(vec![(&generic).into()], [], [], [], &cancel).unwrap();
    assert!(
        catalog
            .holds(&marker, &query(scalar()), &[], &cancel)
            .unwrap()
    );
    assert!(
        !catalog
            .holds(&marker, &query(Ty::builtin(BuiltinType::F32)), &[], &cancel)
            .unwrap()
    );
    let another = table("concrete", marker.clone(), query(scalar()));
    let catalog = ProofCatalog::new(
        vec![(&generic).into(), (&another).into()],
        [],
        [],
        [],
        &cancel,
    )
    .unwrap();
    assert_eq!(
        catalog
            .implementation_count(&marker, &query(scalar()), &[], &cancel)
            .unwrap(),
        2
    );
    assert!(
        !catalog
            .holds(&marker, &query(scalar()), &[], &cancel)
            .unwrap()
    );
    let mut recursive = table("recursive", marker.clone(), scalar());
    recursive.bounds.push(bound(scalar(), marker.clone()));
    let catalog = ProofCatalog::new(vec![(&recursive).into()], [], [], [], &cancel).unwrap();
    assert!(!catalog.holds(&marker, &scalar(), &[], &cancel).unwrap());
    cancel.cancel();
    assert_eq!(
        catalog.holds(&marker, &scalar(), &[], &cancel),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn linked_proofs_normalize_conditional_reverse_outputs_after_substitution() {
    let cancel = CancellationToken::default();
    let root = DefinitionId::root(Protocol::From.module()).unwrap();
    let [forward, reverse] =
        ["TryFrom", "TryInto"].map(|name| root.child(DefinitionKind::Trait, name, 0).unwrap());
    let [item, output] = [forward.clone(), reverse.clone()].map(|owner| {
        owner
            .child(DefinitionKind::AssociatedType, "Error", 0)
            .unwrap()
    });
    let parameter = |owner: DefinitionId, position| GenericParam {
        owner: owner.into(),
        position,
    };
    let mut blanket = table("reverse", nominal(reverse.clone(), vec![]), scalar());
    blanket.key = root.child(DefinitionKind::Impl, "", 0).unwrap().into();
    let [s, d] = [0, 1].map(|pos| parameter(blanket.key.authored().unwrap().clone(), pos));
    let required = nominal(forward.clone(), vec![s.as_type()]);
    let mut implemented = nominal(reverse.clone(), vec![d.as_type()]);
    implemented.associated_types.insert(
        output.clone(),
        Ty::new(TyKind::Projection {
            receiver: Box::new(d.as_type()),
            interface: Box::new(required.clone()),
            member: item.clone(),
            arguments: vec![],
        }),
    );
    blanket
        .key
        .authored()
        .unwrap()
        .child(DefinitionKind::Method, "try_into", 0)
        .unwrap();
    blanket.methods.push(FnDecl {
        implementation: CallableImplementation::Script,
        method_policy: Default::default(),
        host_policy: None,
        signature: FnSignatureCore {
            name: "try_into".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                mutable: false,
                ty: s.as_type(),
            }],
            return_type: binding::result(
                d.as_type(),
                implemented.associated_types[&output].clone(),
            ),
        },
    });
    blanket.bounds.push(bound(d.as_type(), required));
    blanket.trait_type = Ty::interface(implemented);
    blanket.for_type = s.as_type();
    blanket.generic_params = vec![s, d];

    let admitted = |table: &InterfaceTable| {
        ProofCatalog::new(vec![table.into()], [], [], [], &cancel)
            .unwrap()
            .overrides_valid(&cancel)
            .unwrap()
    };
    assert!(admitted(&blanket));
    let mut forged = blanket.clone();
    forged.bounds.clear();
    assert!(!admitted(&forged));
    let mut forged = blanket.clone();
    let TyKind::Trait(mut applied) = forged.trait_type.into_kind() else {
        unreachable!()
    };
    applied.associated_types.insert(output.clone(), scalar());
    forged.trait_type = Ty::interface(applied);
    assert!(!admitted(&forged));

    // Only the trait argument binds T in `impl<T> TryFrom<T> for bool`.
    let dest = Ty::builtin(BuiltinType::Bool);
    let mut leaf = table("forward", nominal(forward.clone(), vec![]), dest.clone());
    let t = parameter(leaf.key.authored().unwrap().clone(), 0);
    let mut provided = nominal(forward.clone(), vec![t.as_type()]);
    provided.associated_types.insert(item.clone(), t.as_type());
    leaf.trait_type = Ty::interface(provided);
    leaf.generic_params = vec![t.clone()];
    let caller = id(DefinitionKind::Function, "caller");
    let contracts = [
        (forward.clone(), "TryFrom", item.clone()),
        (reverse.clone(), "TryInto", output.clone()),
    ]
    .map(|(owner, name, member)| {
        (
            owner.clone(),
            TraitDef {
                name: name.into(),
                generic_params: vec![parameter(owner, 0)],
                bounds: vec![],
                supertraits: vec![],
                methods: vec![],
                associated_consts: vec![],
                conversion_adapter: None,
                associated_types: vec![AssociatedTypeDef {
                    declaration: member,
                    generic_params: vec![],
                    bounds: vec![],
                    parameter_bounds: vec![],
                }],
            },
        )
    });
    let catalog = |tables| {
        ProofCatalog::new(
            tables,
            [],
            contracts.iter().map(|(id, def)| (id.clone(), def)),
            [],
            &cancel,
        )
        .unwrap()
    };
    let requested = |destination, expected| {
        let mut applied = nominal(reverse.clone(), vec![destination]);
        applied.associated_types.insert(output.clone(), expected);
        applied
    };
    let concrete = requested(dest.clone(), scalar());
    let forward_only = catalog(vec![(&leaf).into()]);
    assert!(
        forward_only
            .holds(
                &nominal(forward.clone(), vec![scalar()]),
                &dest,
                &[],
                &cancel
            )
            .unwrap()
    );
    assert!(
        !forward_only
            .holds(
                &nominal(reverse.clone(), vec![dest.clone()]),
                &scalar(),
                &[],
                &cancel
            )
            .unwrap()
    );
    let reverse_error = Ty::new(TyKind::Projection {
        receiver: Box::new(scalar()),
        interface: Box::new(nominal(reverse.clone(), vec![dest.clone()])),
        member: output.clone(),
        arguments: vec![],
    });
    assert_eq!(
        forward_only.normalize(&reverse_error, &cancel).unwrap(),
        reverse_error
    );
    let linked = catalog(vec![(&blanket).into(), (&leaf).into()]);
    assert_eq!(linked.normalize(&reverse_error, &cancel).unwrap(), scalar());
    assert!(linked.holds(&concrete, &scalar(), &[], &cancel).unwrap());
    let mut projected_request = nominal(forward.clone(), vec![scalar()]);
    projected_request
        .associated_types
        .insert(item.clone(), reverse_error);
    assert!(
        linked
            .holds(&projected_request, &dest, &[], &cancel)
            .unwrap()
    );
    assert!(
        !linked
            .holds(
                &requested(dest.clone(), dest.clone()),
                &scalar(),
                &[],
                &cancel
            )
            .unwrap()
    );

    let generic = catalog(vec![(&blanket).into()]);
    let [src, dst] = [0, 1].map(|pos| parameter(caller.clone(), pos).as_type());
    let mut available = nominal(forward.clone(), vec![src.clone()]);
    let requirement = requested(dst.clone(), scalar());
    // An unqualified TryFrom assumption proves the bound, not its concrete output.
    let unqualified = [bound(dst.clone(), available.clone())];
    assert!(
        generic
            .holds(
                &nominal(reverse.clone(), vec![dst.clone()]),
                &src,
                &unqualified,
                &cancel
            )
            .unwrap()
    );
    assert!(
        !generic
            .holds(&requirement, &src, &unqualified, &cancel)
            .unwrap()
    );
    available.associated_types.insert(item.clone(), scalar());
    assert!(
        generic
            .holds(&requirement, &src, &[bound(dst, available)], &cancel)
            .unwrap()
    );
    assert!(!generic.holds(&concrete, &scalar(), &[], &cancel).unwrap());

    let mut cyclic = leaf.clone();
    cyclic
        .bounds
        .push(bound(t.as_type(), nominal(reverse, vec![dest.clone()])));
    let cycle = catalog(vec![(&blanket).into(), (&cyclic).into()]);
    assert!(!cycle.holds(&concrete, &scalar(), &[], &cancel).unwrap());
    let projection = Ty::new(TyKind::Projection {
        receiver: Box::new(dest),
        interface: Box::new(nominal(forward, vec![scalar()])),
        member: item,
        arguments: vec![],
    });
    assert_eq!(cycle.normalize(&projection, &cancel).unwrap(), projection);
}

#[test]
fn nominal_equality_overrides_disable_defaults_and_require_owned_explicit_prerequisites() {
    let cancel = CancellationToken::default();
    let receiver = Ty::native_object(nominal(id(DefinitionKind::NativeType, "Key"), vec![]));
    let partial = table(
        "partial",
        intrinsic::applied(Protocol::PartialEq, vec![]).unwrap(),
        receiver.clone(),
    );
    let eq = table(
        "eq",
        intrinsic::applied(Protocol::Eq, vec![]).unwrap(),
        receiver.clone(),
    );
    let hash = table(
        "hash",
        intrinsic::applied(Protocol::Hash, vec![]).unwrap(),
        receiver.clone(),
    );
    // Eq and Hash each need their explicit predecessor contracts, even when
    // the opaque receiver is owned by the implementation's module.
    for incomplete in [&eq, &hash] {
        let catalog = ProofCatalog::new(vec![incomplete.into()], [], [], [], &cancel).unwrap();
        assert!(!catalog.overrides_valid(&cancel).unwrap());
    }
    let catalog = ProofCatalog::new(vec![(&partial).into()], [], [], [], &cancel).unwrap();
    assert!(catalog.overrides_valid(&cancel).unwrap());
    assert!(
        !catalog
            .holds(
                &intrinsic::applied(Protocol::Eq, vec![]).unwrap(),
                &receiver,
                &[],
                &cancel
            )
            .unwrap()
    );
    let proof_module = |implementations| ProofModule {
        implementations,
        enumerations: vec![],
        contracts: vec![],
        native_declarations: vec![],
    };
    let proofs = ProgramProofs::new(
        vec![
            proof_module(vec![(&partial).into(), (&hash).into()]),
            proof_module(vec![(&eq).into()]),
        ],
        &cancel,
    )
    .unwrap();
    let local = proofs.view([0], &cancel).unwrap();
    assert!(!local.overrides_valid(&cancel).unwrap());
    let linked = proofs.view([1, 0, 1], &cancel).unwrap();
    assert!(linked.overrides_valid(&cancel).unwrap());
    let mut foreign = partial.clone();
    foreign.key = DefinitionId::root(ModuleIdentity::single_file("foreign.kgr"))
        .unwrap()
        .child(DefinitionKind::Impl, "partial", 0)
        .unwrap()
        .into();
    assert!(
        !ProofCatalog::new(vec![(&foreign).into()], [], [], [], &cancel)
            .unwrap()
            .overrides_valid(&cancel)
            .unwrap()
    );
    assert!(
        ProofCatalog::new(
            vec![(&partial).into(), (&partial).into()],
            [],
            [],
            [],
            &cancel
        )
        .is_err()
    );
}

#[test]
fn family_projection_normalization_applies_both_binders_and_rejects_cycles() {
    let cancel = CancellationToken::default();
    let interface = nominal(id(DefinitionKind::Trait, "Project"), vec![]);
    let member = interface
        .declaration
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let mut implementation = table("family", interface.clone(), scalar());
    let parameter = GenericParam {
        owner: implementation.key.authored().unwrap().into(),
        position: 0,
    };
    implementation.generic_params.push(parameter.clone());
    implementation.for_type = Ty::array(Box::new(parameter.as_type()));
    let input = GenericParam {
        owner: (&member).into(),
        position: 0,
    };
    implementation
        .associated_type_families
        .push(AssociatedTypeFamily {
            declaration: member.clone(),
            generic_params: vec![input.clone()],
            bounds: vec![],
            value: Ty::tuple(vec![parameter.as_type(), input.as_type()]),
        });
    let projection = Ty::new(TyKind::Projection {
        receiver: Box::new(Ty::array(Box::new(scalar()))),
        interface: Box::new(interface.clone()),
        member,
        arguments: vec![Ty::builtin(BuiltinType::Bool)],
    });
    let catalog = ProofCatalog::new(vec![(&implementation).into()], [], [], [], &cancel).unwrap();
    assert_eq!(
        catalog.normalize(&projection, &cancel).unwrap(),
        Ty::tuple(vec![scalar(), Ty::builtin(BuiltinType::Bool)])
    );
    implementation.associated_type_families[0].value = projection.clone();
    let catalog = ProofCatalog::new(vec![(&implementation).into()], [], [], [], &cancel).unwrap();
    assert!(catalog.normalize(&projection, &cancel).is_err());
}

#[test]
fn member_defaults_are_limited_to_core_enums_and_proven_payloads() {
    let cancel = CancellationToken::default();
    let user = nominal(id(DefinitionKind::Enum, "Choice"), vec![]);
    let user_layout = EnumLayout {
        declaration: user.declaration.clone(),
        arguments: vec![],
        variants: vec![],
    };
    let object = Ty::structure(nominal(id(DefinitionKind::Struct, "Object"), vec![]));
    for (payload, partial, key) in [
        (scalar(), true, true),
        (Ty::builtin(BuiltinType::F64), true, false),
        (Ty::enumeration(user.clone()), false, false),
        (object, false, false),
        (Ty::array(Box::new(scalar())), false, false),
    ] {
        let layout = wrapper_layout(payload.clone());
        let wrapper = Ty::enumeration(nominal(layout.declaration.clone(), vec![payload]));
        let catalog = ProofCatalog::new(vec![], [&layout, &user_layout], [], [], &cancel).unwrap();
        for (protocol, expected) in [
            (Protocol::PartialEq, partial),
            (Protocol::Eq, key),
            (Protocol::Hash, key),
        ] {
            assert_eq!(
                catalog
                    .holds(
                        &intrinsic::applied(protocol, vec![]).unwrap(),
                        &wrapper,
                        &[],
                        &cancel
                    )
                    .unwrap(),
                expected,
                "{protocol:?}: {wrapper:?}"
            );
        }
    }
}

#[test]
fn recursive_growth_is_bounded_and_host_candidates_participate_in_uniqueness() {
    let cancel = CancellationToken::default();
    let marker = nominal(id(DefinitionKind::Trait, "Marker"), vec![]);
    let mut growing = table("growing", marker.clone(), scalar());
    let parameter = GenericParam {
        owner: growing.key.authored().unwrap().into(),
        position: 0,
    };
    growing.for_type = parameter.as_type();
    growing.generic_params.push(parameter.clone());
    growing.bounds.push(bound(
        Ty::array(Box::new(parameter.as_type())),
        marker.clone(),
    ));
    let catalog = ProofCatalog::new(vec![(&growing).into()], [], [], [], &cancel).unwrap();
    assert_eq!(
        catalog.holds(&marker, &scalar(), &[], &cancel),
        Err(TypeTransformError::LimitExceeded)
    );
    let host = id(DefinitionKind::HostType, "proof_host");
    let member = marker
        .declaration
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let receiver = Ty::host(host);
    let mut applied = marker.clone();
    applied.associated_types.insert(member.clone(), scalar());
    let native_id = id(DefinitionKind::Impl, "host_native");
    let native = ImplDecl {
        generic_params: vec![],
        bounds: vec![],
        trait_type: Some(applied.clone()),
        for_type: receiver.clone(),
        methods: vec![],
    };
    let catalog = ProofCatalog::new(
        vec![Implementation::Native {
            declaration: &native_id,
            implementation: &native,
        }],
        [],
        [],
        [],
        &cancel,
    )
    .unwrap();
    assert_eq!(
        catalog
            .implementation_count(&marker, &receiver, &[], &cancel)
            .unwrap(),
        1
    );
    let projection = Ty::new(TyKind::Projection {
        receiver: Box::new(receiver.clone()),
        interface: Box::new(marker.clone()),
        member,
        arguments: vec![],
    });
    assert_eq!(catalog.normalize(&projection, &cancel).unwrap(), scalar());
    let script = table("host_script", applied, receiver.clone());
    let catalog = ProofCatalog::new(
        vec![
            (&script).into(),
            Implementation::Native {
                declaration: &native_id,
                implementation: &native,
            },
        ],
        [],
        [],
        [],
        &cancel,
    )
    .unwrap();
    assert_eq!(
        catalog
            .implementation_count(&marker, &receiver, &[], &cancel)
            .unwrap(),
        2
    );
    assert_eq!(catalog.normalize(&projection, &cancel).unwrap(), projection);
}

#[test]
fn carried_native_implementations_preserve_key_bounds_and_wrapper_lifting() {
    let cancel = CancellationToken::default();
    let mut set = table(
        "collect_set",
        nominal(id(DefinitionKind::Trait, "FromIterator"), vec![]),
        scalar(),
    );
    let item = GenericParam {
        owner: set.key.authored().unwrap().into(),
        position: 0,
    };
    set.generic_params.push(item.clone());
    set.for_type = Ty::array(Box::new(item.as_type()));
    set.trait_type = Ty::interface(nominal(
        id(DefinitionKind::Trait, "FromIterator"),
        vec![item.as_type()],
    ));
    for kind in [Protocol::Eq, Protocol::Hash] {
        set.bounds.push(bound(
            item.as_type(),
            intrinsic::applied(kind, vec![]).unwrap(),
        ));
    }
    let mut lifted = table(
        "collect_option",
        nominal(id(DefinitionKind::Trait, "FromIterator"), vec![]),
        scalar(),
    );
    let element = GenericParam {
        owner: lifted.key.authored().unwrap().into(),
        position: 0,
    };
    let output = GenericParam {
        owner: lifted.key.authored().unwrap().into(),
        position: 1,
    };
    lifted.generic_params = vec![element.clone(), output.clone()];
    let option = |ty| {
        Ty::enumeration(NominalTy {
            declaration: binding::option_declaration().clone(),
            arguments: vec![ty],
            associated_types: Default::default(),
        })
    };
    lifted.for_type = option(output.as_type());
    lifted.trait_type = Ty::interface(nominal(
        id(DefinitionKind::Trait, "FromIterator"),
        vec![option(element.as_type())],
    ));
    lifted.bounds.push(bound(
        output.as_type(),
        nominal(
            id(DefinitionKind::Trait, "FromIterator"),
            vec![element.as_type()],
        ),
    ));
    let storage = |ty| Ty::array(Box::new(ty));
    let requested = |ty| nominal(id(DefinitionKind::Trait, "FromIterator"), vec![ty]);
    let empty = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    assert!(
        !empty
            .holds(&requested(scalar()), &storage(scalar()), &[], &cancel)
            .unwrap()
    );
    let catalog =
        ProofCatalog::new(vec![(&set).into(), (&lifted).into()], [], [], [], &cancel).unwrap();
    assert!(
        catalog
            .holds(&requested(scalar()), &storage(scalar()), &[], &cancel)
            .unwrap()
    );
    assert!(
        catalog
            .holds(
                &requested(option(scalar())),
                &option(storage(scalar())),
                &[],
                &cancel
            )
            .unwrap()
    );
    let float = Ty::builtin(BuiltinType::F64);
    assert!(
        !catalog
            .holds(
                &requested(float.clone()),
                &storage(float.clone()),
                &[],
                &cancel
            )
            .unwrap()
    );
    assert!(
        !catalog
            .holds(
                &requested(option(float.clone())),
                &option(storage(float)),
                &[],
                &cancel
            )
            .unwrap()
    );
    assert!(
        !catalog
            .holds(
                &requested(Ty::builtin(BuiltinType::Bool)),
                &storage(scalar()),
                &[],
                &cancel
            )
            .unwrap()
    );
    cancel.cancel();
    assert_eq!(
        catalog.holds(&requested(scalar()), &storage(scalar()), &[], &cancel),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn iterator_and_iterable_require_independent_proofs_for_the_same_receiver() {
    let cancel = CancellationToken::default();
    let cursor = Ty::structure(nominal(id(DefinitionKind::Struct, "Cursor"), vec![]));
    let applied = |protocol| {
        let mut interface = intrinsic::applied(protocol, vec![]).unwrap();
        let item = interface
            .declaration
            .child(DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        interface.associated_types.insert(item, scalar());
        interface
    };
    let iterator = applied(Protocol::Iterator);
    let iterable = applied(Protocol::Iterable);
    let next = table("cursor_iterator", iterator.clone(), cursor.clone());
    let iter = table("cursor_iterable", iterable.clone(), cursor.clone());

    let one = ProofCatalog::new(vec![(&next).into()], [], [], [], &cancel).unwrap();
    assert!(one.holds(&iterator, &cursor, &[], &cancel).unwrap());
    assert!(!one.holds(&iterable, &cursor, &[], &cancel).unwrap());

    let both =
        ProofCatalog::new(vec![(&next).into(), (&iter).into()], [], [], [], &cancel).unwrap();
    assert!(both.overrides_valid(&cancel).unwrap());
    assert!(both.holds(&iterator, &cursor, &[], &cancel).unwrap());
    assert!(both.holds(&iterable, &cursor, &[], &cancel).unwrap());
}

#[test]
fn native_next_callback_must_match_the_boxed_cursor_application() {
    let cancel = CancellationToken::default();
    let protocol = Protocol::Iterator;
    let owner = protocol.definition();
    let item = owner
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let member = owner.child(DefinitionKind::Method, "next", 0).unwrap();
    let this = Ty::self_type(owner.clone());
    let projected = Ty::new(TyKind::Projection {
        receiver: Box::new(this.clone()),
        interface: Box::new(nominal(owner.clone(), vec![])),
        member: item.clone(),
        arguments: vec![],
    });
    let declaration = TraitDef {
        conversion_adapter: None,
        name: "Iterator".into(),
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_consts: vec![],
        associated_types: vec![AssociatedTypeDef {
            declaration: item.clone(),
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: vec![],
        }],
        methods: vec![FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Required,
            signature: FnSignatureCore {
                name: "next".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "self".into(),
                    ty: this,
                    mutable: false,
                }],
                return_type: binding::option(projected),
            },
        }],
    };
    let applied = |ty| NominalTy {
        declaration: owner.clone(),
        arguments: vec![],
        associated_types: [(item.clone(), ty)].into(),
    };
    let receiver = Ty::interface(applied(scalar()));
    let callback = |output: Ty| {
        let interface = applied(output.clone());
        NativeCallableApplication {
            origin: NativeCallableOrigin::ProtocolAdapter,
            requirement: NativeCallableRequirement {
                receiver: receiver.clone(),
                interface: interface.clone(),
                member: member.clone(),
                arguments: vec![],
            },
            instance: ConcreteFunctionIdentity {
                declaration: DefinitionId::root(ModuleIdentity::single_file("proof.kgr")).unwrap(),
                arguments: vec![],
                generated: Some(
                    GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                        protocol,
                        receiver: receiver.clone(),
                        interface: Some(interface),
                    })
                    .into(),
                ),
            },
            implementation: CallableImplementation::Script,
            signature: Signature {
                params: vec![receiver.clone()],
                result: binding::option(output),
            },
            effects: EffectSet::native_call(),
        }
    };
    let matching = callback(scalar());
    let forged = callback(Ty::builtin(BuiltinType::Bool));
    let catalog = ProofCatalog::new(vec![], [], [(owner, &declaration)], [], &cancel).unwrap();
    assert!(matching.valid(&catalog, &cancel).unwrap());
    assert!(forged.structurally_valid());
    assert!(!forged.valid(&catalog, &cancel).unwrap());
}

#[test]
fn equality_composition_uses_carried_payloads_and_explicit_storage_implementations() {
    let cancel = CancellationToken::default();
    let key = Ty::structure(nominal(id(DefinitionKind::Struct, "Key"), vec![]));
    let partial = table(
        "key_partial",
        intrinsic::applied(Protocol::PartialEq, vec![]).unwrap(),
        key.clone(),
    );
    let instance = nominal(id(DefinitionKind::Enum, "Chain"), vec![]);
    let chain = Ty::enumeration(instance.clone());
    let layout = EnumLayout {
        declaration: instance.declaration,
        arguments: vec![],
        variants: vec![EnumVariantLayout {
            reports_failure: false,
            shape: Default::default(),
            declaration: id(DefinitionKind::Variant, "Next"),
            payload: vec![key.clone(), chain.clone()],
        }],
    };
    let catalog = ProofCatalog::new(vec![(&partial).into()], [&layout], [], [], &cancel).unwrap();
    assert!(catalog.uses_custom_equality(&chain, &cancel).unwrap());
    assert!(
        catalog
            .uses_custom_equality(&Ty::tuple(vec![chain.clone()]), &cancel)
            .unwrap()
    );
    let storages = [Ty::array(Box::new(key))];
    let wrappers = storages
        .iter()
        .cloned()
        .map(wrapper_layout)
        .collect::<Vec<_>>();
    let catalog = ProofCatalog::new(
        vec![(&partial).into()],
        iter::once(&layout).chain(wrappers.iter()),
        [],
        [],
        &cancel,
    )
    .unwrap();
    for storage in storages {
        assert!(
            !catalog
                .uses_custom_equality(
                    &Ty::enumeration(NominalTy {
                        declaration: binding::option_declaration().clone(),
                        arguments: vec![storage],
                        associated_types: Default::default()
                    }),
                    &cancel
                )
                .unwrap()
        );
    }
    let empty = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    assert_eq!(
        empty.uses_custom_equality(&chain, &cancel),
        Err(TypeTransformError::InvalidContract)
    );
    let mut deep = scalar();
    for _ in 0..=MAX_DEPTH {
        deep = Ty::tuple(vec![deep]);
    }
    assert_eq!(
        empty.uses_custom_equality(&deep, &cancel),
        Err(TypeTransformError::LimitExceeded)
    );
    cancel.cancel();
    assert_eq!(
        catalog.uses_custom_equality(&chain, &cancel),
        Err(TypeTransformError::Cancelled)
    );
}
