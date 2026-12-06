use super::compile;
use kagari_bytecode::{instruction::BytecodeInstruction, program::verify_program};
use kagari_exec::exec_types::PublicItem;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn artifact_inheritance_cycles_and_missing_parent_implementations_are_rejected() {
    let artifact = compile("pub trait Parent {} pub trait Child: Parent {} struct S {} impl Parent for S {} impl Child for S {} fn main() {}").unwrap();
    for cycle in [true, false] {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        if cycle {
            let parent = module
                .public_items
                .iter()
                .find_map(|item| match item {
                    PublicItem::Trait(ty) if ty.name == "Child" => Some(ty.supertraits[0].clone()),
                    _ => None,
                })
                .unwrap();
            let PublicItem::Trait(ty) = module
                .public_items
                .iter_mut()
                .find(|item| matches!(item, PublicItem::Trait(ty) if ty.name == "Parent"))
                .unwrap()
            else {
                unreachable!()
            };
            ty.supertraits.push(parent);
        } else {
            module.public_items.retain(|item| !matches!(item, PublicItem::InterfaceTable(table) if matches!((table.trait_type).kind(), TyKind::Trait(ty) if ty.declaration.clone().name().unwrap() == "Parent")));
        }
        assert!(verify_program(&program, &Default::default()).is_err());
    }
}

#[test]
fn closed_parent_upcasts_reject_wrong_applications_and_direction() {
    let artifact = compile(include_str!("../../../../../tests/fixtures/language/trait_inheritance/direct/generic_parent_tables_are_compiled_before_upcasting.kgr")).unwrap();
    verify_program(&artifact.program, &Default::default()).unwrap();
    for mutation in ["argument", "arity", "direction", "table"] {
        let mut program = artifact.program.clone();
        let root = &mut program.modules[program.root.index()];
        if mutation == "table" {
            let parent = root
                .interface_tables
                .iter_mut()
                .find_map(|table| {
                    table
                        .parents
                        .iter_mut()
                        .find(|parent| parent.interface.declaration.name() == Some("Read"))
                })
                .expect("closed parent mapping");
            assert_eq!(
                parent.implementation.arguments,
                [Ty::builtin(BuiltinType::I32)]
            );
            parent.implementation.arguments[0] = Ty::builtin(BuiltinType::String);
        } else {
            let (source, target) = root
                .functions
                .iter_mut()
                .flat_map(|function| &mut function.instructions)
                .find_map(|instruction| match instruction {
                    BytecodeInstruction::UpcastInterface { source, target, .. }
                        if source.declaration.name() == Some("Child")
                            && target.declaration.name() == Some("Read") =>
                    {
                        Some((source, target))
                    }
                    _ => None,
                })
                .expect("explicit Child<i32> to Read<i32> upcast");
            assert_eq!(target.arguments, [Ty::builtin(BuiltinType::I32)]);
            match mutation {
                "argument" => target.arguments[0] = Ty::builtin(BuiltinType::String),
                "arity" => target.arguments.clear(),
                "direction" => std::mem::swap(source, target),
                _ => unreachable!(),
            }
        }
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "forged closed parent {mutation}"
        );
    }
}
