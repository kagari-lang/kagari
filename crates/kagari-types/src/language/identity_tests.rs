//! Reserved language names are recognized by their complete declaration identity.
use crate::language::{Protocol, binding};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};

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
