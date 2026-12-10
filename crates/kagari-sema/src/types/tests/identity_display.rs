//! Allocation order is not diagnostic display order.

use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

#[test]
fn diagnostic_names_preserve_canonical_order() {
    for members in [["Z", "A"], ["A", "Z"]] {
        let owner = DefinitionId::root(ModuleIdentity::single_file("display.kgr"))
            .unwrap()
            .child(DefinitionKind::Trait, "View", 0)
            .unwrap();
        let mut interface = NominalTy {
            declaration: owner.clone(),
            arguments: vec![Ty::builtin(BuiltinType::String)],
            associated_types: Default::default(),
        };
        for member in members {
            let id = owner
                .child(DefinitionKind::AssociatedType, member, 0)
                .unwrap();
            interface.associated_types.insert(
                id,
                Ty::builtin(if member == "A" {
                    BuiltinType::Bool
                } else {
                    BuiltinType::I32
                }),
            );
        }
        assert_eq!(
            Ty::interface(interface).display_name(),
            "View<String, A = bool, Z = i32>"
        );
    }
}
