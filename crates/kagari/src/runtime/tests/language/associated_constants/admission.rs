use crate::BytecodeArtifact;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use kagari_base::identity::DefinitionKind;
use kagari_exec::{declarations::AssociatedConstDef, exec_types::PublicItem};
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn malformed_constant_records_and_dynamic_interface_forgery_are_rejected() {
    let engine = standard_engine(Default::default());
    let artifact = engine.compile_to_artifact(SourceFile::new("constants.kgr", "pub trait Limit { const VALUE: i32; } struct Number {} impl Limit for Number { const VALUE: i32 = 42; } fn main() -> i32 { Number::VALUE }"),  Default::default()).unwrap();
    BytecodeArtifact::from_program(
        artifact.program.clone(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    for mutation in 0..4 {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        if mutation < 2 {
            let record = module
                .public_items
                .iter_mut()
                .find_map(|item| {
                    if let PublicItem::Trait(record) = item {
                        Some(record)
                    } else {
                        None
                    }
                })
                .unwrap();
            if mutation == 0 {
                record
                    .associated_consts
                    .push(record.associated_consts[0].clone());
            } else {
                record.associated_consts[0].default_value = Some("const-v1:i32:00042".into());
            }
        } else {
            let table = module
                .public_items
                .iter_mut()
                .find_map(|item| {
                    if let PublicItem::InterfaceTable(table) = item {
                        Some(table)
                    } else {
                        None
                    }
                })
                .unwrap();
            if mutation == 2 {
                table.associated_consts.clear();
            } else {
                table.associated_consts[0].value = "const-v1:i32:2147483648".into();
            }
        }
        assert!(
            BytecodeArtifact::from_program(program, Default::default(), &Default::default())
                .is_err()
        );
    }
    let dynamic = engine.compile_to_artifact(SourceFile::new("dynamic.kgr", "pub trait Read { fn read(self) -> i32; } struct Number {} impl Read for Number { fn read(self) -> i32 { 42 } } fn main() -> i32 { val x: Read = Number {}; x.read() }"),  Default::default()).unwrap();
    BytecodeArtifact::from_program(
        dynamic.program.clone(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let mut program = dynamic.program;
    let module = &mut program.modules[program.root.index()];
    let identity = module
        .public_items
        .iter()
        .find_map(|item| {
            let PublicItem::InterfaceTable(table) = item else {
                return None;
            };
            let TyKind::Trait(interface) = table.trait_type.kind() else {
                return None;
            };
            Some(interface.declaration.clone())
        })
        .unwrap();
    let record = module
        .public_items
        .iter_mut()
        .find_map(|item| {
            if let PublicItem::Trait(record) = item {
                Some(record)
            } else {
                None
            }
        })
        .unwrap();
    record.associated_consts.push(AssociatedConstDef {
        declaration: identity.child(DefinitionKind::Const, "VALUE", 0).unwrap(),
        ty: Ty::builtin(BuiltinType::I32),
        default_value: Some("const-v1:i32:42".into()),
    });
    assert!(
        BytecodeArtifact::from_program(program, Default::default(), &Default::default()).is_err()
    );
}
