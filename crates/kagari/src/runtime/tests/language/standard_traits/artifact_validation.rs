//! Source-free admission of standard implementation records and their prerequisites.
use crate::BytecodeArtifact;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::program::verify_program;
use kagari_exec::exec_types::PublicItem;
use kagari_source::source::SourceFile;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn malformed_standard_implementations_and_reserved_modules_are_rejected() {
    let engine = standard_engine(Default::default());
    let artifact = engine.compile_to_artifact(SourceFile::new("format-wire.kgr", "use std::fmt::{Debug};\nstruct Item {} impl Debug for Item { fn debug(self)->String { \"ok\" } } fn main()->i32 { val item=Item {}; item.debug(); 42 }"),Default::default()).unwrap();

    verify_program(&artifact.program, &Default::default()).unwrap();
    for mutation in 0..5 {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        if mutation == 0 {
            module.identity =
                ModuleIdentity::new("kagari-core", module.identity.segments()).unwrap();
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
            match mutation {
                1 => table.methods[0].signature.return_type = Ty::builtin(BuiltinType::I32),
                2 => {
                    let mut kind = table.trait_type.kind().clone();
                    let TyKind::Trait(trait_type) = &mut kind else {
                        panic!("trait");
                    };
                    trait_type.declaration = Protocol::Hash.definition();
                    table.trait_type = Ty::new(kind);
                }
                3 => table.methods.clear(),
                _ => {
                    let mut kind = table.trait_type.kind().clone();
                    let TyKind::Trait(trait_type) = &mut kind else {
                        panic!("trait");
                    };
                    trait_type.arguments.push(Ty::builtin(BuiltinType::I32));
                    table.trait_type = Ty::new(kind);
                }
            }
        }
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "mutation {mutation}"
        );
        assert!(
            BytecodeArtifact::from_program(program, Default::default(), &Default::default())
                .is_err()
        );
    }
}

#[test]
fn portable_hash_implementations_require_explicit_comparison_contracts() {
    let artifact = standard_engine(Default::default())
        .compile_to_artifact(
            SourceFile::new(
                "key-wire.kgr",
                r#"use std::hash::{Hash};

struct Key {val id:i32}
impl PartialEq for Key {fn eq(self,other:Self)->bool {self.id==other.id}}
impl Eq for Key {}
impl Hash for Key {fn hash(self)->i64 {self.id.hash()}}
fn main()->i64 {Key{id:1}.hash()}
"#,
            ),
            Default::default(),
        )
        .unwrap();
    for missing in [Protocol::Eq, Protocol::PartialEq] {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        module.public_items.retain(|item| !matches!(item,PublicItem::InterfaceTable(table) if matches!((table.trait_type).kind(), TyKind::Trait(t) if t.declaration == missing.definition())));
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "missing {missing:?}"
        );
    }
}
