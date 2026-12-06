use crate::tests::bytecode::*;
use kagari_bytecode::program::{BytecodeProgram, ModuleRef, verify_program};
use kagari_exec::{layout::validate_layouts, updates::UpdateEvidence};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};

#[test]
fn executable_function_identities_survive_lowering_and_reject_mismatched_records() {
    let module = common::bytecode_ok(
        "fn id<T>(value: T) -> T { value } fn other(value: i32) -> i32 { value } fn main() -> i32 { id(1) + other(2) }",
    );
    assert!(
        module.modules[module.root.index()]
            .functions
            .iter()
            .all(|function| {
                function.identity.is_some()
                    && module.modules[module.root.index()].function_table[function.id.index()]
                        .identity
                        == function.identity
            })
    );
    let generic = module.modules[module.root.index()]
        .functions
        .iter()
        .position(|function| {
            function.identity.as_ref().is_some_and(|identity| {
                identity.declaration.name().is_some_and(|name| name == "id")
            })
        })
        .expect("reachable generic instance");
    assert_eq!(
        module.modules[module.root.index()].functions[generic]
            .identity
            .as_ref()
            .unwrap()
            .arguments,
        [Ty::builtin(kagari_types::scalar::BuiltinType::I32)]
    );
    let mut mismatched_record = module.clone();
    mismatched_record.modules[mismatched_record.root.index()].function_table[generic].identity =
        None;
    assert!(matches!(
        verify_program(&mismatched_record, &Default::default()),
        Err(BytecodeVerificationError::FunctionRecordMismatch { .. })
    ));
    let mut duplicate = module.clone();
    let other = duplicate.modules[duplicate.root.index()]
        .functions
        .iter()
        .position(|function| {
            function.identity.as_ref().is_some_and(|identity| {
                identity
                    .declaration
                    .name()
                    .is_some_and(|name| name == "other")
            })
        })
        .unwrap();
    duplicate.modules[duplicate.root.index()].functions[other].identity =
        duplicate.modules[duplicate.root.index()].functions[generic]
            .identity
            .clone();
    duplicate.modules[duplicate.root.index()].function_table[other].identity =
        duplicate.modules[duplicate.root.index()].functions[other]
            .identity
            .clone();
    assert!(matches!(
        verify_program(&duplicate, &Default::default()),
        Err(BytecodeVerificationError::InvalidFunctionIdentity { .. })
    ));
    let mut foreign = module.clone();
    common::edit_definition(
        &mut foreign.modules[foreign.root.index()].functions[generic]
            .identity
            .as_mut()
            .unwrap()
            .declaration,
        |module, _| *module = ModuleIdentity::new("foreign", module.segments()).unwrap(),
    );
    foreign.modules[foreign.root.index()].function_table[generic].identity =
        foreign.modules[foreign.root.index()].functions[generic]
            .identity
            .clone();
    assert!(matches!(
        verify_program(&foreign, &Default::default()),
        Err(BytecodeVerificationError::InvalidFunctionIdentity { .. })
    ));
    let mut wrong_kind = module.clone();
    common::edit_definition(
        &mut wrong_kind.modules[wrong_kind.root.index()].functions[generic]
            .identity
            .as_mut()
            .unwrap()
            .declaration,
        |_, segments| segments.last_mut().unwrap().kind = DefinitionKind::Struct,
    );
    wrong_kind.modules[wrong_kind.root.index()].function_table[generic].identity =
        wrong_kind.modules[wrong_kind.root.index()].functions[generic]
            .identity
            .clone();
    assert!(matches!(
        verify_program(&wrong_kind, &Default::default()),
        Err(BytecodeVerificationError::InvalidFunctionIdentity { .. })
    ));
    let mut oversized = module.clone();
    oversized.modules[oversized.root.index()].functions[generic]
        .identity
        .as_mut()
        .unwrap()
        .arguments = vec![
        Ty::builtin(kagari_types::scalar::BuiltinType::I32);
        kagari_exec::decode_limits::MAX_NESTED_RECORDS + 1
    ];
    oversized.modules[oversized.root.index()].function_table[generic].identity =
        oversized.modules[oversized.root.index()].functions[generic]
            .identity
            .clone();
    assert!(matches!(
        KbcArtifact::from_program(oversized, Default::default(), &Default::default()),
        Err(ArtifactValidationError::ResourceLimit(
            "nested module record limit exceeded"
        ))
    ));
    let mut unresolved = module;
    unresolved.modules[unresolved.root.index()].functions[generic]
        .identity
        .as_mut()
        .unwrap()
        .arguments[0] = Ty::parameter(GenericParam {
        owner: unresolved.modules[unresolved.root.index()].function_table[generic]
            .identity
            .as_ref()
            .unwrap()
            .declaration
            .clone()
            .into(),
        position: 0,
    });
    unresolved.modules[unresolved.root.index()].function_table[generic].identity =
        unresolved.modules[unresolved.root.index()].functions[generic]
            .identity
            .clone();
    assert!(matches!(
        verify_program(&unresolved, &Default::default()),
        Err(BytecodeVerificationError::InvalidFunctionIdentity { .. })
    ));
}

#[test]
fn artifact_loader_rejects_invalid_struct_layouts_slots_and_initializers() {
    let original = common::bytecode_ok(
        "struct P { var x: i32, val fixed: bool } fn main() -> i32 { val p = P { fixed: true, x: 1 }; p.x = 2; p.x }",
    );
    let valid =
        KbcArtifact::from_program(original.clone(), Default::default(), &Default::default())
            .unwrap();
    for corruption in 0..7 {
        let mut module = original.clone();
        match corruption {
            0 => {
                let member = &mut module.modules[module.root.index()];
                member.structures.push(member.structures[0].clone());
            }
            1 => common::edit_definition(
                &mut module.modules[module.root.index()].structures[0].fields[0].declaration,
                |module, _| *module = module.child("foreign").unwrap(),
            ),
            2 => module.modules[module.root.index()].structures[0].fields[0].mutable = false,
            _ => {
                for instruction in module.modules[module.root.index()]
                    .functions
                    .iter_mut()
                    .flat_map(|function| &mut function.instructions)
                {
                    match instruction {
                        BytecodeInstruction::MakeStruct {
                            structure, fields, ..
                        } => match corruption {
                            3 => *structure = StructId::new(999),
                            4 => {
                                fields.pop();
                            }
                            5 => fields.swap(0, 1),
                            _ => {}
                        },
                        BytecodeInstruction::ReadAggregateField { field, .. }
                            if corruption == 6 =>
                        {
                            field.slot = u32::MAX
                        }
                        _ => {}
                    }
                }
            }
        }
        assert!(
            KbcArtifact::from_program(
                module.clone(),
                ArtifactBuildOptions::default(),
                &Default::default()
            )
            .is_err()
        );
        let mut corrupted = valid.clone();
        corrupted.program = module;
        let bytes = corrupted.to_bytes().unwrap();
        let artifact = KbcArtifact::from_bytes(&bytes).unwrap();
        assert!(
            matches!(
                artifact
                    .validate_for_loader(&ArtifactCompatibility::default(), &Default::default()),
                Err(ArtifactValidationError::Bytecode(_))
            ),
            "corruption {corruption}"
        );
    }
}

#[test]
fn executable_struct_fields_require_concrete_resolved_types() {
    let module = common::bytecode_ok(
        "struct Box<T> { val value: T } fn main() -> i32 { Box<i32> { value: 42 }.value }",
    );
    let declaration = &module.modules[module.root.index()].structures[0]
        .declaration
        .clone();
    for ty in [
        Ty::parameter(GenericParam {
            owner: declaration.into(),
            position: 0,
        }),
        Ty::structure(NominalTy {
            associated_types: Default::default(),
            declaration: declaration.clone(),
            arguments: vec![Ty::builtin(BuiltinType::Bool)],
        }),
        Ty::builtin(BuiltinType::Bool),
    ] {
        let mut invalid = module.clone();
        invalid.modules[invalid.root.index()].structures[0].fields[0].ty = ty;
        assert!(verify_program(&invalid, &Default::default()).is_err());
    }
}

#[test]
fn struct_instances_must_match_public_templates_locally_and_across_modules() {
    let owner = common::bytecode_ok(
        "pub struct Box<T> { var values: [T] } fn main() -> i32 { Box<i32> { values: [42] }.values[0] }",
    );
    let mut importer = BytecodeModule {
        identity: ModuleIdentity::single_file("importer.kgr"),
        structures: owner.modules[owner.root.index()].structures.clone(),
        dependencies: vec![ModuleRef::new(0)],
        ..Default::default()
    };
    let program = |importer| {
        let declaration_owner = BytecodeModule {
            identity: owner.modules[owner.root.index()].identity.clone(),
            public_items: owner.modules[owner.root.index()].public_items.clone(),
            ..Default::default()
        };
        BytecodeProgram {
            exports: Default::default(),
            update_evidence: UpdateEvidence {
                source_manifest: None,
                sources: vec![],
                bodies: vec![],
                initializers: vec![],
                targets: vec![],
                selections: vec![],
            },
            root: ModuleRef::new(1),
            modules: vec![declaration_owner, importer],
        }
    };
    verify_program(&program(importer.clone()), &Default::default()).unwrap();
    for mutation in 0..4 {
        let mut invalid = owner.clone();
        match mutation {
            0 => {
                invalid.modules[invalid.root.index()].structures[0].fields[0].ty =
                    Ty::array(Box::new(Ty::builtin(BuiltinType::Bool)))
            }
            1 => invalid.modules[invalid.root.index()].structures[0].fields[0].mutable = false,
            2 => {
                invalid.modules[invalid.root.index()].structures[0].fields[0].name = "other".into();
                common::edit_definition(
                    &mut invalid.modules[invalid.root.index()].structures[0].fields[0].declaration,
                    |_, segments| segments.last_mut().unwrap().name = "other",
                );
            }
            _ => invalid.modules[invalid.root.index()].structures[0]
                .fields
                .clear(),
        }
        assert_eq!(
            verify_program(&invalid, &Default::default()),
            Err(BytecodeVerificationError::InvalidStructLayout)
        );
        importer.structures = invalid.modules[invalid.root.index()].structures.clone();
        // Layout shape validation alone cannot check correspondence to a supplier.
        validate_layouts(&importer.structures, &Default::default()).unwrap();
        assert_eq!(
            verify_program(&program(importer.clone()), &Default::default()),
            Err(BytecodeVerificationError::InvalidStructLayout)
        );
    }
}

#[test]
fn executable_layouts_reject_noncanonical_declaration_and_member_identities() {
    let module = common::bytecode_ok(
        "pub struct Item { val value: i32 } pub enum Token { Data(i32) } fn main() -> i32 { val token = Token::Data(1); Item { value: 42 }.value }",
    );
    let enumeration = module.modules[module.root.index()]
        .enumerations
        .iter()
        .position(|layout| {
            *layout.declaration.module() == module.modules[module.root.index()].identity
        })
        .unwrap();
    for mutation in 0..6 {
        let mut invalid = module.clone();
        let member = &mut invalid.modules[invalid.root.index()];
        let (declaration, child) = if mutation < 3 {
            let layout = &mut member.structures[0];
            (&mut layout.declaration, &mut layout.fields[0].declaration)
        } else {
            let layout = &mut member.enumerations[enumeration];
            (&mut layout.declaration, &mut layout.variants[0].declaration)
        };
        match mutation % 3 {
            0 => {
                common::edit_definition(declaration, |_, segments| segments[0].occurrence = 1);
                common::edit_definition(child, |_, segments| segments[0].occurrence = 1);
            }
            1 => common::edit_definition(child, |_, segments| segments[1].occurrence = 1),
            _ => {
                common::edit_definition(declaration, |_, segments| segments.insert(0, segments[0]));
                common::edit_definition(child, |_, segments| segments.insert(0, segments[0]));
            }
        }
        assert_eq!(
            verify_program(&invalid, &Default::default()),
            Err(if mutation < 3 {
                BytecodeVerificationError::InvalidStructLayout
            } else {
                BytecodeVerificationError::InvalidEnumLayout
            })
        );
    }
}
