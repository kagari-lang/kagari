//! Canonical language names remain distinct from scoped declaration evidence.
use crate::language::{Protocol, binding, identity};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, map::DefinitionContext};

#[test]
fn protocol_lookup_requires_exact_identity_in_the_retained_scope() {
    let context = DefinitionContext::new().unwrap();
    let before = context.snapshot();
    for protocol in Protocol::ALL {
        let module = protocol.module();
        let root = context.intern_root(&module).unwrap();
        let wrong_kind = context
            .intern_child(root, DefinitionKind::Struct, protocol.name(), 0)
            .unwrap();
        let duplicate = context
            .intern_child(root, DefinitionKind::Trait, protocol.name(), 1)
            .unwrap();
        let foreign_root = context
            .intern_root(&ModuleIdentity::new("application", module.segments()).unwrap())
            .unwrap();
        let foreign = context
            .intern_child(foreign_root, DefinitionKind::Trait, protocol.name(), 0)
            .unwrap();
        let missing = context.snapshot();
        assert_eq!(protocol.definition(&missing), None);
        for impostor in [wrong_kind, duplicate, foreign] {
            assert_eq!(Protocol::from_definition(&impostor, &missing), None);
        }

        let declaration = context.intern(&identity(protocol)).unwrap();
        let installed = context.snapshot();
        assert_eq!(protocol.definition(&installed), Some(declaration));
        assert_eq!(
            Protocol::from_definition(&declaration, &installed),
            Some(protocol)
        );
        assert_eq!(protocol.definition(&missing), None);
        assert_eq!(Protocol::from_definition(&declaration, &before), None);

        let adopted = DefinitionContext::new().unwrap();
        adopted.intern(&identity(Protocol::Try)).unwrap();
        let remap = adopted.import(&installed, [declaration]).unwrap();
        let adopted_id = remap.map(declaration).unwrap();
        let adopted_table = adopted.snapshot();
        assert_ne!(adopted_id, declaration);
        assert_eq!(protocol.definition(&adopted_table), Some(adopted_id));
        assert_eq!(
            Protocol::from_definition(&adopted_id, &adopted_table),
            Some(protocol)
        );
        assert_eq!(
            Protocol::from_definition(&declaration, &adopted_table),
            None
        );
    }
}

#[test]
fn nominal_matching_checks_the_complete_name_and_retained_scope() {
    let context = DefinitionContext::new().unwrap();
    let name = binding::option_declaration();
    let root = context.intern_root(name.module()).unwrap();
    let foreign_module = ModuleIdentity::new("application", ["option"]).unwrap();
    let foreign_root = context.intern_root(&foreign_module).unwrap();
    let impostors = [
        (root, DefinitionKind::Struct, 0),
        (root, DefinitionKind::Enum, 1),
        (foreign_root, DefinitionKind::Enum, 0),
    ]
    .map(|(parent, kind, occurrence)| {
        context
            .intern_child(parent, kind, "Option", occurrence)
            .unwrap()
    });
    let nested = context
        .intern_child(impostors[0], DefinitionKind::Enum, "Option", 0)
        .unwrap();
    let before = context.snapshot();
    let option = context
        .intern_child(root, DefinitionKind::Enum, "Option", 0)
        .unwrap();
    let table = context.snapshot();
    let other = DefinitionContext::new().unwrap();
    other.intern(&name).unwrap();

    assert!(binding::matches(&option, &name, &table));
    for impostor in impostors.into_iter().chain([nested, root]) {
        assert!(!binding::matches(&impostor, &name, &table));
    }
    assert!(!binding::matches(&option, &name, &before));
    assert!(!binding::matches(&option, &name, &other.snapshot()));
}
