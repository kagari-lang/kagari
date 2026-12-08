use crate::tests::common;
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::verify::{VerifiedCompactProgram, VerifyError};
use kagari_exec::exec_types::PublicItem;

fn owner(module: &ModuleIdentity, kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(module.clone()).unwrap();
    root.child(kind, name, 0).unwrap()
}

#[test]
fn interface_tables_require_distinct_local_impl_identities() {
    let original = common::compact_ok(
        "struct Player { val value: i32 } pub trait Display { fn show(self) -> i32; } impl Display for Player { fn show(self) -> i32 { self.value } } fn main() -> i32 { 1 }",
    );
    let table_index = original.modules[original.root.index()]
        .contract
        .public_items
        .iter()
        .position(|item| matches!(item, PublicItem::InterfaceTable(_)))
        .expect("checked interface table");
    let PublicItem::InterfaceTable(table) = &original.modules[original.root.index()]
        .contract
        .public_items[table_index]
    else {
        unreachable!()
    };
    assert_eq!(
        *table.key.authored().unwrap().module(),
        original.modules[original.root.index()].identity
    );
    assert_eq!(table.key.authored().unwrap().depth(), 1);
    assert_eq!(
        table.key.authored().unwrap().kind().unwrap(),
        DefinitionKind::Impl
    );
    assert!(table.key.authored().unwrap().name().unwrap().is_empty());
    for corruption in 0..3 {
        let mut module = original.clone();
        let PublicItem::InterfaceTable(table) =
            &mut module.modules[module.root.index()].contract.public_items[table_index]
        else {
            unreachable!()
        };
        let kagari_exec::exec_types::bridges::InterfaceTableKey::Authored(declaration) =
            &mut table.key
        else {
            unreachable!()
        };
        common::edit_definition(declaration, |module, segments| match corruption {
            0 => *module = ModuleIdentity::new("foreign", module.segments()).unwrap(),
            1 => segments[0].kind = DefinitionKind::Trait,
            _ => segments[0].name = "fabricated",
        });
        assert!(matches!(
            VerifiedCompactProgram::new(module, &Default::default()),
            Err(VerifyError::InvalidProduct(_))
        ));
    }
    for corruption in 0..3 {
        let mut module = original.clone();
        let PublicItem::InterfaceTable(table) =
            &mut module.modules[module.root.index()].contract.public_items[table_index]
        else {
            unreachable!()
        };
        match corruption {
            0 => table.methods[0].signature.return_type = Ty::builtin(BuiltinType::Bool),
            1 => table.methods[0].signature.params[0].mutable = true,
            _ => table.methods[0].signature.params[0].ty = Ty::builtin(BuiltinType::I32),
        }
        assert!(matches!(
            VerifiedCompactProgram::new(module, &Default::default()),
            Err(VerifyError::InvalidProduct(_))
        ));
    }
    let mut wrong_trait = original.clone();
    let PublicItem::InterfaceTable(table) = &mut wrong_trait.modules[wrong_trait.root.index()]
        .contract
        .public_items[table_index]
    else {
        unreachable!()
    };
    let mut kind = table.trait_type.kind().clone();
    let TyKind::Trait(reference) = &mut kind else {
        unreachable!()
    };
    common::edit_definition(&mut reference.declaration, |_, segments| {
        segments[0].occurrence = 1
    });
    table.trait_type = Ty::new(kind);
    assert!(matches!(
        VerifiedCompactProgram::new(wrong_trait, &Default::default()),
        Err(VerifyError::InvalidProduct(_))
    ));
    let mut duplicate = original.clone();
    let duplicate_table = duplicate.modules[duplicate.root.index()]
        .contract
        .public_items[table_index]
        .clone();
    duplicate.modules[duplicate.root.index()]
        .contract
        .public_items
        .push(duplicate_table);
    assert!(matches!(
        VerifiedCompactProgram::new(duplicate, &Default::default()),
        Err(VerifyError::InvalidProduct(_))
    ));
    for corruption in 0..3 {
        let mut module = original.clone();
        let PublicItem::InterfaceTable(table) =
            &mut module.modules[module.root.index()].contract.public_items[table_index]
        else {
            unreachable!()
        };
        match corruption {
            0 => table.methods.clear(),
            1 => table.methods[0].signature.name = "other".into(),
            _ => table.methods.push(table.methods[0].clone()),
        }
        assert!(matches!(
            VerifiedCompactProgram::new(module, &Default::default()),
            Err(VerifyError::InvalidProduct(_))
        ));
    }
}

#[test]
fn public_signatures_reject_foreign_parameters_invalid_arity_and_escaped_self() {
    let original = common::compact_ok(
        "use std::hash::{Hash};\npub fn plain() -> i32 { 1 } pub trait Identity { fn same<T: Eq + Hash + PartialEq>(self, value: T) -> T; }",
    );
    for corruption in 0..8 {
        let mut module = original.clone();
        let identity = module.modules[module.root.index()].identity.clone();
        let (functions, traits) = module.modules[module.root.index()]
            .contract
            .public_items
            .split_at_mut(1);
        let PublicItem::Function(function) = &mut functions[0] else {
            panic!("public function")
        };
        let PublicItem::Trait(interface) = &mut traits[0] else {
            panic!("public trait")
        };
        let function = &mut function.signature;
        let method = &mut interface.methods[0].signature;
        match corruption {
            0 => {
                let owner = &mut method.generic_params[0].owner;
                let mut declaration = owner.authored().expect("authored method binder").clone();
                common::edit_definition(&mut declaration, |module, _| {
                    *module = ModuleIdentity::new("foreign", module.segments()).unwrap()
                });
                *owner = declaration.into();
            }
            1 => {
                if let TyKind::Parameter(mut binder) = method.params[1].ty.kind().clone() {
                    binder.position = 99;
                    method.params[1].ty = Ty::parameter(binder);
                }
            }
            2 => {
                function.return_type =
                    Ty::self_type(owner(&identity, DefinitionKind::Trait, "Identity"))
            }
            3 => {
                function.return_type = Ty::enumeration(kagari_types::ty::NominalTy {
                    declaration: kagari_types::language::binding::result_declaration(),
                    arguments: vec![Ty::builtin(BuiltinType::I32)],
                    associated_types: Default::default(),
                })
            }
            4 => {
                function.return_type = Ty::structure(NominalTy {
                    associated_types: Default::default(),
                    declaration: owner(&identity, DefinitionKind::Trait, "Identity"),
                    arguments: vec![],
                })
            }
            5 => function.generic_params.push(GenericParam {
                owner: owner(&identity, DefinitionKind::Function, "plain").into(),
                position: 0,
            }),
            6 => method.bounds[0].constraints.reverse(),
            _ => {
                let constraint = method.bounds[0].constraints[0].clone();
                method.bounds[0].constraints.insert(0, constraint);
            }
        }
        // Public signatures must agree with their retained named declarations.
        assert!(
            matches!(
                VerifiedCompactProgram::new(module, &Default::default()),
                Err(VerifyError::InvalidProduct(_))
            ),
            "corruption {corruption}"
        );
    }
    let mut module = original;
    let identity = module.modules[module.root.index()].identity.clone();
    let PublicItem::Trait(interface) =
        &mut module.modules[module.root.index()].contract.public_items[1]
    else {
        panic!("public trait")
    };
    interface.methods[0].signature.return_type =
        Ty::self_type(owner(&identity, DefinitionKind::Trait, "Other"));
    assert!(matches!(
        VerifiedCompactProgram::new(module, &Default::default()),
        Err(VerifyError::InvalidProduct(_))
    ));
}
