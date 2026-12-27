//! Reserved language names are recognized by their complete declaration identity.
use crate::{
    language::{Protocol, binding},
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};

#[test]
fn protocol_recognition_requires_the_exact_language_identity() {
    for protocol in Protocol::ALL {
        let module = protocol.module();
        let root = DefinitionId::root(module.clone()).unwrap();
        let exact = root
            .child(DefinitionKind::Trait, protocol.name(), 0)
            .unwrap();
        let wrong_kind = root
            .child(DefinitionKind::Struct, protocol.name(), 0)
            .unwrap();
        let duplicate = root
            .child(DefinitionKind::Trait, protocol.name(), 1)
            .unwrap();
        let foreign_root =
            DefinitionId::root(ModuleIdentity::new("application", module.segments()).unwrap())
                .unwrap();
        let foreign = foreign_root
            .child(DefinitionKind::Trait, protocol.name(), 0)
            .unwrap();
        let nested = wrong_kind
            .child(DefinitionKind::Trait, protocol.name(), 0)
            .unwrap();
        assert_eq!(protocol.definition(), exact);
        assert_eq!(Protocol::from_definition(&exact), Some(protocol));
        for impostor in [wrong_kind, duplicate, foreign, nested] {
            assert_eq!(Protocol::from_definition(&impostor), None);
        }
    }
}

#[test]
fn range_bindings_recognize_only_bounded_core_value_applications() {
    let root = DefinitionId::root(ModuleIdentity::new("kagari-core", ["ops"]).unwrap()).unwrap();
    let item = Ty::builtin(BuiltinType::String);
    let application = |declaration| NominalTy {
        declaration,
        arguments: vec![item.clone()],
        associated_types: Default::default(),
    };
    for (kind, name, inclusive) in [
        (RangeKind::Exclusive, "Range", Some(false)),
        (RangeKind::Inclusive, "RangeInclusive", Some(true)),
        (RangeKind::From, "RangeFrom", None),
        (RangeKind::To, "RangeTo", None),
        (RangeKind::ToInclusive, "RangeToInclusive", None),
        (RangeKind::Full, "RangeFull", None),
    ] {
        let id = root.child(DefinitionKind::Struct, name, 0).unwrap();
        assert_eq!(binding::range_declaration(kind), id);
        let mut nominal = application(id);
        if kind == RangeKind::Full {
            nominal.arguments.clear();
        }
        let ty = Ty::value_struct(nominal);
        let expected = inclusive.map(|flag| (&item, flag));
        assert_eq!(binding::bounded_range(&ty), expected);
    }

    let foreign = DefinitionId::root(ModuleIdentity::new("application", ["ops"]).unwrap()).unwrap();
    for (parent, occurrence) in [(&foreign, 0), (&root, 1)] {
        let id = parent
            .child(DefinitionKind::Struct, "Range", occurrence)
            .unwrap();
        let ty = Ty::value_struct(application(id));
        assert_eq!(binding::bounded_range(&ty), None);
    }
    let range = application(binding::range_declaration(RangeKind::Exclusive));
    assert_eq!(binding::bounded_range(&Ty::structure(range.clone())), None);
    for arguments in [vec![], vec![item.clone(), item.clone()]] {
        let ty = Ty::value_struct(NominalTy {
            arguments,
            ..range.clone()
        });
        assert_eq!(binding::bounded_range(&ty), None);
    }
}

#[test]
fn nominal_matching_checks_the_complete_name() {
    let name = binding::option_declaration();
    let root = DefinitionId::root(name.module().clone()).unwrap();
    let foreign_root =
        DefinitionId::root(ModuleIdentity::new("application", ["option"]).unwrap()).unwrap();
    let impostors = [
        (&root, DefinitionKind::Struct, 0),
        (&root, DefinitionKind::Enum, 1),
        (&foreign_root, DefinitionKind::Enum, 0),
    ]
    .map(|(parent, kind, occurrence)| parent.child(kind, "Option", occurrence).unwrap());
    let nested = impostors[0]
        .child(DefinitionKind::Enum, "Option", 0)
        .unwrap();
    let option = root.child(DefinitionKind::Enum, "Option", 0).unwrap();
    assert!(binding::matches(&option, &name));
    assert!(binding::member_comparison(&option));
    for impostor in impostors.into_iter().chain([nested, root]) {
        assert!(!binding::matches(&impostor, &name));
        assert!(!binding::member_comparison(&impostor));
    }
}
