use crate::runtime::tests::language::library_namespaces::standard_engine;
use kagari_bytecode::program::verify_program;
use kagari_exec::exec_types::PublicItem;
use kagari_source::source::SourceFile;
use kagari_types::{
    language::Protocol,
    ty::{Ty, TyKind},
};

#[test]
fn portable_operator_contracts_reject_wrong_inputs_and_outputs() {
    let artifact = standard_engine(Default::default())
        .compile_to_artifact(
            SourceFile::new(
                "operator-wire.kgr",
                r#"use std::ops::{Add};

struct Number{val value:i32}
impl Add<i32> for Number {type Output=i32;fn add(self,rhs:i32)->i32 {self.value+rhs}}
fn main()->i32 {Number{value:20}+22}
"#,
            ),
            Default::default(),
        )
        .unwrap();

    verify_program(&artifact.program, &Default::default()).unwrap();
    for corrupt_input in [false, true] {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        let table = module
            .public_items
            .iter_mut()
            .find_map(|item| {
                let PublicItem::InterfaceTable(table) = item else {
                    return None;
                };
                let TyKind::Trait(interface) = table.trait_type.kind() else {
                    return None;
                };
                (Protocol::from_definition(&interface.declaration) == Some(Protocol::Add))
                    .then_some(table)
            })
            .unwrap();
        let mut kind = table.trait_type.kind().clone();
        let TyKind::Trait(interface) = &mut kind else {
            unreachable!()
        };
        if corrupt_input {
            interface.arguments.clear();
        } else {
            interface.associated_types.clear();
        }
        table.trait_type = Ty::new(kind);
        assert!(verify_program(&program, &Default::default()).is_err());
    }
}
