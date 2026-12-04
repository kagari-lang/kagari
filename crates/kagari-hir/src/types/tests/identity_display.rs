//! Allocation order is not diagnostic display order.

use crate::types::{NominalType, TypeId};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::scalar::BuiltinType;

#[test]
fn diagnostic_names_preserve_canonical_order() {
    for members in [["Z", "A"], ["A", "Z"]] {
        let owner = DefinitionId::root(ModuleIdentity::single_file("display.kgr"))
            .unwrap()
            .child(DefinitionKind::Trait, "View", 0)
            .unwrap();
        let mut interface = NominalType {
            declaration: owner.clone(),
            arguments: vec![TypeId::Builtin(BuiltinType::String)],
            associated_types: Default::default(),
        };
        for member in members {
            let id = owner
                .child(DefinitionKind::AssociatedType, member, 0)
                .unwrap();
            interface.associated_types.insert(
                id,
                TypeId::Builtin(if member == "A" {
                    BuiltinType::Bool
                } else {
                    BuiltinType::I32
                }),
            );
        }
        assert_eq!(
            TypeId::Trait(interface).display_name(),
            "View<String, A = bool, Z = i32>"
        );
    }
}
