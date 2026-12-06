use crate::BytecodeArtifact;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::program::verify_program;
use kagari_exec::exec_types::PublicItem;
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{AssociatedTypeDef, AssociatedTypeFamily},
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind},
};

#[test]
fn unused_family_metadata_is_verified_before_loading() {
    let engine = standard_engine(Default::default());
    let artifact = engine.compile_to_artifact(SourceFile::new("families.kgr", "pub trait Extra {} pub trait Family { type Item<T: PartialEq>: PartialEq; fn make<T: PartialEq>(self, value:T)->Self::Item<T>; } struct N {} impl Family for N { type Item<U> = U; fn make<V: PartialEq>(self, value:V)->V { value } } fn main()->i32 { 42 }"),  Default::default()).unwrap();

    verify_program(&artifact.program, &Default::default()).unwrap();
    let root = DefinitionId::root(
        artifact.program.modules[artifact.program.root.index()]
            .identity
            .clone(),
    )
    .unwrap();
    // Use a carried ordinary trait, so rejection tests a stronger family
    // requirement rather than an unknown or incorrectly scoped declaration.
    let stronger = NominalTy {
        declaration: root.child(DefinitionKind::Trait, "Extra", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    for mutation in 0..10 {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        if mutation < 3 {
            let record = module
                .public_items
                .iter_mut()
                .find_map(|item| {
                    if let PublicItem::Trait(record) = item {
                        (record.name == "Family").then_some(record)
                    } else {
                        None
                    }
                })
                .unwrap();
            match mutation {
                0 => {
                    let owner = &mut record.associated_types[0].generic_params[0].owner;
                    *owner = owner.authored().unwrap().parent().unwrap().into();
                }
                1 => record.associated_types[0].generic_params[0].position = 1,
                _ => {
                    let mut kind = record.methods[0].signature.return_type.kind().clone();
                    let TyKind::Projection { arguments, .. } = &mut kind else {
                        panic!("projection")
                    };
                    arguments.clear();
                    record.methods[0].signature.return_type = Ty::new(kind);
                }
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
            let family = &mut table.associated_type_families[0];
            match mutation {
                3 => family.generic_params[0].owner = table.key.authored().unwrap().into(),
                4 => family.generic_params[0].position = 1,
                5 => family.generic_params.clear(),
                6 => family.value = Ty::builtin(BuiltinType::Unit),
                7 => family.bounds.push(GenericBound {
                    ty: Ty::parameter(GenericParam {
                        owner: family.generic_params[0].owner.clone(),
                        position: 0,
                    }),
                    constraints: vec![stronger.clone()],
                }),
                8 => {
                    let parent = family.declaration.parent().unwrap();
                    let segment = family.declaration.segments().pop().unwrap();
                    family.declaration = parent
                        .child(segment.kind, "Unknown", segment.occurrence)
                        .unwrap();
                }
                _ => {
                    family.value = Ty::new(TyKind::Projection {
                        receiver: Box::new(table.for_type.clone()),
                        interface: Box::new(match table.trait_type.kind() {
                            TyKind::Trait(v) => v.clone(),
                            _ => unreachable!(),
                        }),
                        member: family.declaration.clone(),
                        arguments: vec![Ty::parameter(GenericParam {
                            owner: family.generic_params[0].owner.clone(),
                            position: 0,
                        })],
                    })
                }
            }
        }
        assert!(
            BytecodeArtifact::from_program(program, Default::default(), &Default::default())
                .is_err(),
            "accepted mutation {mutation}"
        );
    }
}

#[test]
fn complete_family_metadata_cannot_make_a_dynamic_interface() {
    let engine = standard_engine(Default::default());
    let artifact = engine.compile_to_artifact(SourceFile::new("dynamic.kgr", "pub trait Read { fn read(self)->i32; } struct N {} impl Read for N { fn read(self)->i32 { 42 } } fn main()->i32 { val x: Read = N {}; x.read() }"),  Default::default()).unwrap();

    verify_program(&artifact.program, &Default::default()).unwrap();
    let mut program = artifact.program.clone();
    let module = &mut program.modules[program.root.index()];
    let (interface, implementation) = module
        .public_items
        .iter()
        .find_map(|item| {
            let PublicItem::InterfaceTable(table) = item else {
                return None;
            };
            let TyKind::Trait(interface) = table.trait_type.kind() else {
                return None;
            };
            Some((
                interface.declaration.clone(),
                table.key.authored().unwrap().clone(),
            ))
        })
        .unwrap();
    let member = interface
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let binder = implementation
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    for item in &mut module.public_items {
        match item {
            PublicItem::Trait(record) => record.associated_types.push(AssociatedTypeDef {
                declaration: member.clone(),
                generic_params: vec![GenericParam {
                    owner: (&member).into(),
                    position: 0,
                }],
                parameter_bounds: Vec::new(),
                bounds: Vec::new(),
            }),
            PublicItem::InterfaceTable(table) => {
                table.associated_type_families.push(AssociatedTypeFamily {
                    declaration: member.clone(),
                    generic_params: vec![GenericParam {
                        owner: (&binder).into(),
                        position: 0,
                    }],
                    bounds: Vec::new(),
                    value: Ty::parameter(GenericParam {
                        owner: (&binder).into(),
                        position: 0,
                    }),
                })
            }
            _ => {}
        }
    }
    assert!(
        BytecodeArtifact::from_program(program, Default::default(), &Default::default()).is_err()
    );
}
