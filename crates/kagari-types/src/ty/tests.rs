use super::*;
use kagari_base::identity::ModuleIdentity;

#[test]
fn hot_leaves_share_data_and_composites_order_structurally() {
    for kind in [
        TyKind::Builtin(BuiltinType::I32),
        TyKind::Builtin(BuiltinType::Unit),
        TyKind::Unknown,
        TyKind::Error,
        TyKind::Tuple(vec![]),
    ] {
        assert!(Arc::ptr_eq(&Ty::new(kind.clone()).0, &Ty::new(kind).0));
    }

    let tuple = |builtin| Ty::tuple(vec![Ty::array(Box::new(Ty::builtin(builtin)))]);
    let later = tuple(BuiltinType::I32);
    let earlier = tuple(BuiltinType::Bool);
    let independently_allocated = tuple(BuiltinType::I32);
    assert!(!Arc::ptr_eq(&later.0, &independently_allocated.0));
    assert!(earlier < later);
    assert_eq!(later.cmp(&independently_allocated), Ordering::Equal);
    assert_eq!(later, independently_allocated);
    let hashes = RandomState::new();
    assert_eq!(
        hashes.hash_one(later),
        hashes.hash_one(independently_allocated)
    );
}

#[test]
fn flags_cover_every_projection_input_and_keep_recovery_distinct() {
    let interface = DefinitionId::root(ModuleIdentity::single_file("types.kgr"))
        .unwrap()
        .child(DefinitionKind::Trait, "Family", 0)
        .unwrap();
    let member = interface
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let parameter = GenericParam {
        owner: (&interface).into(),
        position: 0,
    }
    .as_type();
    let projection = Ty::new(TyKind::Projection {
        arguments: vec![Ty::error()],
        receiver: Box::new(Ty::infer(7)),
        interface: Box::new(NominalTy {
            declaration: interface.clone(),
            arguments: vec![parameter, Ty::self_type(interface)],
            associated_types: [(member.clone(), Ty::unknown())].into(),
        }),
        member,
    });
    let wrapped = Ty::tuple(vec![Ty::array(Box::new(projection))]);
    assert!(wrapped.has_infer() && wrapped.has_unknown() && wrapped.has_error());
    assert!(wrapped.contains_parameter() && wrapped.contains_self_type());
    assert!(wrapped.contains_projection() && wrapped.is_unresolved());
    assert!(!wrapped.is_concrete());

    // A projected member can have its own arguments in addition to
    // arguments and associated bindings on its interface.
    let mut components = Vec::new();
    let text = wrapped.display_with_names(&|_| Some("Input"), |range, target| {
        let identity = match target {
            DisplayTarget::Definition(id) => id.name().unwrap().to_owned(),
            DisplayTarget::Parameter(p) => format!("#{}", p.position),
            DisplayTarget::Native(native) => panic!("unexpected {native:?}"),
        };
        components.push((range, identity));
    });
    assert_eq!(text, "([<_ as Family<Input, Self, Item = _>>::Item<_>],)");
    assert_eq!(
        components
            .iter()
            .map(|(range, id)| (&text[range.start..range.end], id.as_str()))
            .collect::<Vec<_>>(),
        [
            ("Family", "Family"),
            ("Input", "#0"),
            ("Self", "Family"),
            ("Item", "Item"),
            ("Item", "Item")
        ]
    );
    assert!(!Ty::unknown().has_error() && !Ty::error().has_unknown());
}
