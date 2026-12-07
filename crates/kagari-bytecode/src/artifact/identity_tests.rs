//! Scope, verification evidence and canonical file boundaries of executable metadata.
use crate::{
    artifact::{
        ArtifactBuildOptions, ArtifactHeader, ArtifactValidationError, KBC_ARTIFACT_FORMAT_VERSION,
        KbcArtifact, MAX_ARTIFACT_BYTES, MAX_ARTIFACT_MODULES, encode_program_facts,
        wire::instruction::BytecodeInstructionRecord,
    },
    instruction::{BytecodeInstruction, HostFieldId, JumpTarget, Slot},
    module::{
        BytecodeFunction, BytecodeModule, BytecodeSemanticSlots, FunctionMetadata, FunctionRecord,
        InstructionOrigin, RootSlotLayout,
    },
    program::{BytecodeProgram, ModuleRef, updates, verified::VerifiedBytecodeProgram},
    verifier::BytecodeVerificationError,
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::wire::PortableDefinitionTable;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, references::DefinitionReferenceError},
};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{
        FieldDef, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    },
    effects::EffectSet,
    exec_types::{PublicItem, TraitContract},
    ids::FunctionRef,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
};
use kagari_types::{
    declaration::VariantDef,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
    visibility::Visibility,
};
use std::io::Cursor;

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .reject_trailing_bytes()
        .with_limit(MAX_ARTIFACT_BYTES)
}

#[test]
fn retired_instruction_tags_do_not_alias_current_instructions() {
    let encoding = PortableDefinitionTable::encode([]).unwrap();
    let instruction = BytecodeInstruction::MakeRange {
        dst: Slot::new(0),
        start: Some(Slot::new(1)),
        end: None,
        ty: Ty::range(Box::new(Ty::builtin(BuiltinType::I32)), RangeKind::From),
    };
    let cancel = CancellationToken::default();
    let record = BytecodeInstructionRecord::encode(&instruction, &encoding, &cancel).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let bytes = codec().serialize(&record).unwrap();
    assert_eq!(bytes[..4], 12u32.to_le_bytes());
    let decoded: BytecodeInstructionRecord = codec().deserialize(&bytes).unwrap();
    assert!(matches!(
        decoded.decode(&decoding, &cancel).unwrap(),
        BytecodeInstruction::MakeRange { dst, start: Some(start), end: None, ty }
            if dst == Slot::new(0) && start == Slot::new(1)
                && ty == Ty::range(Box::new(Ty::builtin(BuiltinType::I32)), RangeKind::From)));

    for tag in [11u32, 30, 31, 32, 33] {
        let retired: BytecodeInstructionRecord = codec().deserialize(&tag.to_le_bytes()).unwrap();
        assert!(codec().serialize(&retired).is_err());
        assert!(matches!(
            retired.decode(&decoding, &cancel),
            Err(DefinitionReferenceError::InvalidContract)
        ));
    }
    let r = Slot::new;
    let field = HostFieldId::new(7);
    for (instruction, expected) in [
        (
            BytecodeInstruction::Jump {
                target: JumpTarget::new(2),
            },
            [34u32, 2].as_slice(),
        ),
        (
            BytecodeInstruction::HostGetField {
                dst: r(3),
                receiver: r(1),
                field,
            },
            &[40, 3, 1, 7],
        ),
        (
            BytecodeInstruction::HostSetField {
                receiver: r(1),
                field,
                value: r(3),
            },
            &[41, 1, 7, 3],
        ),
    ] {
        let record = BytecodeInstructionRecord::encode(&instruction, &encoding, &cancel).unwrap();
        let bytes = codec().serialize(&record).unwrap();
        let (words, remaining) = bytes.as_chunks::<4>();
        assert!(remaining.is_empty());
        let words: Vec<_> = words.iter().copied().map(u32::from_le_bytes).collect();
        assert_eq!(words, expected);
        let record: BytecodeInstructionRecord = codec().deserialize(&bytes).unwrap();
        assert_eq!(record.decode(&decoding, &cancel).unwrap(), instruction);
    }
}

#[test]
fn private_types_round_trip_preserves_bounds_and_rejects_forged_authority() {
    let identity = ModuleIdentity::single_file("private-types");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let hidden = root.child(DefinitionKind::Struct, "Hidden", 0).unwrap();
    let leaf = root.child(DefinitionKind::Struct, "Leaf", 0).unwrap();
    let field = hidden.child(DefinitionKind::Field, "value", 0).unwrap();
    let marker = root.child(DefinitionKind::Trait, "Marker", 0).unwrap();
    let unknown = root.child(DefinitionKind::Trait, "Unknown", 0).unwrap();
    let foreign_root = DefinitionId::root(ModuleIdentity::single_file("other")).unwrap();
    let foreign = foreign_root
        .child(DefinitionKind::Struct, "Hidden", 0)
        .unwrap();
    let parameter = GenericParam {
        owner: (&hidden).into(),
        position: 0,
    };
    let mut module = BytecodeModule {
        identity,
        private_types: vec![
            TypeDeclaration {
                declaration: hidden.clone(),
                definition: TypeDef {
                    name: "Hidden".into(),
                    kind: TypeDefKind::Struct,
                    generic_params: vec![parameter.clone()],
                    bounds: vec![GenericBound {
                        ty: parameter.as_type(),
                        constraints: vec![NominalTy {
                            declaration: marker.clone(),
                            arguments: vec![],
                            associated_types: Default::default(),
                        }],
                    }],
                    variants: vec![],
                    fields: vec![FieldDef {
                        host_policy: None,
                        visibility: Visibility::Private,
                        name: "value".into(),
                        ty: parameter.as_type(),
                        mutable: false,
                    }],
                },
            },
            // Declaration-only evidence must not force an otherwise unused layout.
            TypeDeclaration {
                declaration: leaf.clone(),
                definition: TypeDef {
                    name: "Leaf".into(),
                    kind: TypeDefKind::Struct,
                    generic_params: vec![],
                    bounds: vec![],
                    variants: vec![],
                    fields: vec![],
                },
            },
        ],
        trait_contracts: vec![TraitContract {
            declaration: marker,
            abi: TraitDef {
                name: "Marker".into(),
                generic_params: vec![],
                bounds: vec![],
                supertraits: vec![],
                methods: vec![],
                associated_types: vec![],
                associated_consts: vec![],
                conversion_adapter: None,
            },
        }],
        ..Default::default()
    };
    module.structures.push(StructLayout {
        declaration: hidden.clone(),
        arguments: vec![parameter.as_type()],
        fields: vec![StructFieldLayout {
            declaration: field,
            name: "value".into(),
            ty: parameter.as_type(),
            visibility: Visibility::Private,
            mutable: false,
        }],
    });
    let artifact = KbcArtifact::from_program(
        BytecodeProgram {
            update_evidence: crate::program::updates::empty(),
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![module],
        },
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let bytes = artifact.to_bytes().unwrap();
    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    let imported = &decoded;
    assert_eq!(
        imported.program.modules[0].private_types,
        artifact.program.modules[0].private_types
    );
    assert!(imported.program.modules[0].public_items.is_empty());
    assert!(imported.program.modules[0].external_types.is_empty());
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    imported
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();

    for corruption in 0..13 {
        let mut forged = artifact.clone();
        let module = &mut forged.program.modules[0];
        match corruption {
            0 => module.private_types[0].declaration = foreign.clone(),
            1 => module.private_types[0].definition.generic_params[0].owner = (&leaf).into(),
            2 => module.private_types[0].definition.generic_params[0].position = 1,
            3 => module.private_types[0].definition.name = "Wrong".into(),
            4 => module.private_types[0].definition.kind = TypeDefKind::Enum,
            5 => module.private_types.push(module.private_types[0].clone()),
            6 => module
                .public_items
                .push(PublicItem::Type(module.private_types[0].definition.clone())),
            7 => module.private_types[0].definition.fields[0].ty = Ty::builtin(BuiltinType::Bool),
            8 => module.private_types[0].definition.fields[0].visibility = Visibility::Public,
            9 => module.private_types[0].definition.fields[0].mutable = true,
            10 => {
                module.private_types[0].definition.bounds[0].constraints[0].declaration =
                    hidden.clone()
            }
            11 => {
                module.private_types[0].definition.bounds[0].constraints[0].declaration =
                    unknown.clone()
            }
            12 => {
                let invalid_application = Ty::structure(NominalTy {
                    declaration: leaf.clone(),
                    arguments: vec![Ty::builtin(BuiltinType::I32)],
                    associated_types: Default::default(),
                });
                module.private_types[0].definition.fields[0].ty = invalid_application.clone();
                module.structures[0].fields[0].ty = invalid_application;
            }
            _ => unreachable!(),
        }
        let bytes = forged.to_bytes().unwrap();
        let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
        let imported = &decoded;
        let result = imported.validate_for_loader(&Default::default(), &Default::default());
        assert!(
            matches!(result, Err(ArtifactValidationError::Bytecode(_))),
            "corruption {corruption}: {result:?}"
        );
        if corruption <= 10 {
            assert!(
                matches!(
                    result,
                    Err(ArtifactValidationError::Bytecode(
                        BytecodeVerificationError::InvalidPublicAbi
                    ))
                ),
                "corruption {corruption}: {result:?}"
            );
        }
    }
}

#[test]
fn enum_blueprint_links_nested_generic_payload_against_its_declaration() {
    let cancel = CancellationToken::default();
    let identity = ModuleIdentity::single_file("packet");
    let packet = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Enum, "Packet", 0)
        .unwrap();
    let supplier = ModuleIdentity::single_file("supplier");
    let cell = DefinitionId::root(supplier.clone())
        .unwrap()
        .child(DefinitionKind::Struct, "Cell", 0)
        .unwrap();
    let parameter = GenericParam {
        owner: (&packet).into(),
        position: 0,
    };
    let cell_type = |arguments| {
        Ty::structure(NominalTy {
            declaration: cell.clone(),
            arguments,
            associated_types: Default::default(),
        })
    };
    let payload = cell_type(vec![parameter.as_type()]);
    let blueprint = EnumLayout {
        declaration: packet.clone(),
        arguments: vec![parameter.as_type()],
        variants: vec![EnumVariantLayout {
            declaration: packet.child(DefinitionKind::Variant, "Data", 0).unwrap(),
            reports_failure: false,
            shape: Default::default(),
            payload: vec![payload.clone()],
        }],
    };
    let artifact = KbcArtifact::from_program(
        BytecodeProgram {
            update_evidence: updates::empty(),
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![
                BytecodeModule {
                    identity,
                    dependencies: vec![ModuleRef::new(1)],
                    enumerations: vec![blueprint.clone()],
                    public_items: vec![PublicItem::Type(TypeDef {
                        name: "Packet".into(),
                        kind: TypeDefKind::Enum,
                        generic_params: vec![parameter.clone()],
                        bounds: vec![],
                        fields: vec![],
                        variants: vec![VariantDef {
                            name: "Data".into(),
                            reports_failure: false,
                            shape: Default::default(),
                            payload: vec![payload],
                        }],
                    })],
                    ..Default::default()
                },
                BytecodeModule {
                    identity: supplier,
                    public_items: vec![PublicItem::Type(TypeDef {
                        name: "Cell".into(),
                        kind: TypeDefKind::Struct,
                        generic_params: vec![GenericParam {
                            owner: (&cell).into(),
                            position: 0,
                        }],
                        bounds: vec![],
                        fields: vec![],
                        variants: vec![],
                    })],
                    ..Default::default()
                },
            ],
        },
        Default::default(),
        &cancel,
    )
    .unwrap();
    let round_trip =
        |artifact: &KbcArtifact| KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let decoded = round_trip(&artifact);
    assert!(decoded.source.is_none());
    let verified = decoded.into_verified(&Default::default(), &cancel).unwrap();
    let program = verified.bytecode().program();
    assert!(
        program
            .modules
            .iter()
            .all(|module| module.structures.is_empty())
    );
    let root = program.root.index();
    let applied = program.modules[root].enumerations[0]
        .apply(&[Ty::builtin(BuiltinType::I32)], &cancel)
        .unwrap()
        .into_owned();
    assert_eq!(
        applied.variants[0].payload,
        [cell_type(vec![Ty::builtin(BuiltinType::I32)])]
    );

    let reject = |forged: KbcArtifact| {
        round_trip(&forged)
            .into_verified(&Default::default(), &cancel)
            .expect_err("malformed enum layout was admitted")
    };
    let mut wrong_arity = artifact.clone();
    let declaring_module = &mut wrong_arity.program.modules[root];
    let PublicItem::Type(declaration) = &mut declaring_module.public_items[0] else {
        unreachable!();
    };
    // A matching enum declaration and blueprint cannot supply Cell's arity.
    let invalid = cell_type(vec![parameter.as_type(), parameter.as_type()]);
    declaration.variants[0].payload[0] = invalid.clone();
    declaring_module.enumerations[0].variants[0].payload[0] = invalid;
    assert!(matches!(
        reject(wrong_arity),
        ArtifactValidationError::Bytecode(BytecodeVerificationError::InvalidHostInterface(_))
    ));

    let mut missing_dependency = artifact.clone();
    missing_dependency.program.modules[root]
        .dependencies
        .clear();
    assert!(matches!(
        reject(missing_dependency),
        ArtifactValidationError::Bytecode(BytecodeVerificationError::InvalidPublicAbi)
    ));

    let mut copied_blueprint = artifact.clone();
    copied_blueprint.program.modules.push(BytecodeModule {
        identity: ModuleIdentity::single_file("consumer"),
        dependencies: vec![ModuleRef::new(root)],
        enumerations: vec![blueprint],
        ..Default::default()
    });
    assert!(matches!(
        reject(copied_blueprint),
        ArtifactValidationError::Bytecode(BytecodeVerificationError::InvalidEnumLayout)
    ));

    let mut missing_closed_layout = artifact;
    missing_closed_layout.program.modules[root]
        .enumerations
        .push(applied);
    assert!(matches!(
        reject(missing_closed_layout),
        ArtifactValidationError::Bytecode(BytecodeVerificationError::InvalidEnumLayout)
    ));
}

#[test]
fn consuming_artifact_verification_rejects_changed_code_and_envelope() {
    let artifact = KbcArtifact::from_program(
        BytecodeProgram {
            update_evidence: crate::program::updates::empty(),
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule::default()],
        },
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let verified = artifact
        .clone()
        .into_verified(&Default::default(), &Default::default())
        .unwrap();
    assert_eq!(verified.bytecode().program().modules.len(), 1);
    assert!(verified.source_package().is_none());

    let mut changed = artifact.clone();
    changed.program.modules[0].source_name = "changed".into();
    assert!(matches!(
        changed.into_verified(&Default::default(), &Default::default()),
        Err(ArtifactValidationError::ContentHashMismatch)
    ));
    let mut invalid = artifact.clone();
    invalid.program.root = ModuleRef::new(1);
    assert!(matches!(
        invalid.into_verified(&Default::default(), &Default::default()),
        Err(ArtifactValidationError::Bytecode(_))
    ));
    let mut incompatible = artifact;
    incompatible.header.runtime_abi_version = "invalid".into();
    assert!(matches!(
        incompatible.into_verified(&Default::default(), &Default::default()),
        Err(ArtifactValidationError::RuntimeAbiMismatch { .. })
    ));

    // Mutable extraction never carries the verification seal to the changed code.
    let mut extracted = verified.into_bytecode().into_unverified();
    extracted.root = ModuleRef::new(1);
    assert!(matches!(
        VerifiedBytecodeProgram::new(extracted, &Default::default()),
        Err(ArtifactValidationError::Bytecode(_))
    ));
}

#[test]
fn source_free_array_elements_require_exact_host_identity() {
    let cancel = CancellationToken::default();
    let identity = ModuleIdentity::single_file("array-element");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let host = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let structure = root.child(DefinitionKind::Struct, "Player", 0).unwrap();
    let definition = TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::Opaque,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    // No element values or destination semantic facts can independently reject the operand.
    let array = |declaration| BytecodeInstruction::MakeArray {
        dst: Slot::new(0),
        element: Ty::host(declaration),
        elements: vec![],
    };
    let id = FunctionRef::new(0);
    let effects = EffectSet::allocation();
    let program = updates::fixtures::certify(BytecodeProgram {
        update_evidence: updates::empty(),
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity,
            types: vec![ValueType::Unit, ValueType::HeapObject],
            external_types: vec![TypeDeclaration {
                declaration: host.clone(),
                definition: definition.clone(),
            }],
            public_items: vec![PublicItem::Type(definition)],
            function_table: vec![FunctionRecord {
                id,
                identity: None,
                name: "make".into(),
                params: vec![],
                return_type: ValueType::Unit,
                effects,
            }],
            functions: vec![BytecodeFunction {
                id,
                name: "make".into(),
                slot_count: 1,
                metadata: FunctionMetadata {
                    return_type: ValueType::Unit,
                    slots: vec![ValueType::HeapObject],
                    roots: RootSlotLayout::from_types(&[ValueType::HeapObject]),
                    origins: (0..2)
                        .map(|instruction| InstructionOrigin {
                            instruction,
                            span: Default::default(),
                            line: None,
                            column: None,
                        })
                        .collect(),
                    effects,
                    ..Default::default()
                },
                instructions: vec![array(host), BytecodeInstruction::Return(None)],
                ..Default::default()
            }],
            ..Default::default()
        }],
    });
    let mut artifact = KbcArtifact::from_program(program, Default::default(), &cancel).unwrap();

    let decode = |artifact: &KbcArtifact| {
        let bytes = artifact.to_bytes().unwrap();

        KbcArtifact::from_bytes(&bytes)
            .unwrap()
            .into_verified(&Default::default(), &cancel)
    };
    decode(&artifact).unwrap();

    artifact.program.modules[0].functions[0].instructions[0] = array(structure);
    artifact.program = updates::fixtures::certify(artifact.program);
    artifact.header.content_hash = artifact.compute_content_hash().unwrap();
    let Err(error) = decode(&artifact) else {
        panic!("wrong-kind element was admitted");
    };
    assert!(
        matches!(error, ArtifactValidationError::Bytecode(BytecodeVerificationError::InvalidOperation {
        function, reason: "invalid array element type",
    }) if function == id),
        "{error:?}"
    );
}

#[test]
fn bytecode_seal_rejects_in_memory_resource_exhaustion() {
    let oversized = BytecodeProgram {
        update_evidence: crate::program::updates::empty(),
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule::default(); MAX_ARTIFACT_MODULES + 1],
    };
    assert!(matches!(
        VerifiedBytecodeProgram::new(oversized, &Default::default()),
        Err(ArtifactValidationError::ResourceLimit(_))
    ));
}

#[test]
fn memory_artifacts_reject_oversized_strings_before_fingerprinting() {
    let valid = BytecodeProgram {
        update_evidence: crate::program::updates::empty(),
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule::default()],
    };
    {
        let mut program = valid.clone();
        program.modules[0].source_name = "x".repeat(MAX_ARTIFACT_BYTES as usize);
        assert!(matches!(
            KbcArtifact::from_program(program, Default::default(), &Default::default()),
            Err(ArtifactValidationError::ResourceLimit(
                "artifact encoded size limit exceeded"
            ))
        ));
    }
    let mut artifact =
        KbcArtifact::from_program(valid, Default::default(), &Default::default()).unwrap();
    artifact.header.compiler_fingerprint = "x".repeat(MAX_ARTIFACT_BYTES as usize);
    assert!(matches!(
        artifact.validate_for_loader(&Default::default(), &Default::default()),
        Err(ArtifactValidationError::ResourceLimit(
            "artifact encoded size limit exceeded"
        ))
    ));
    assert!(
        artifact
            .to_bytes()
            .unwrap_err()
            .message()
            .contains("artifact encoded size limit exceeded")
    );
}

#[test]
fn decoder_rejects_old_versions_trailing_bytes_and_oversized_lengths() {
    let artifact = KbcArtifact::from_program(
        BytecodeProgram {
            update_evidence: crate::program::updates::empty(),
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule::default()],
        },
        ArtifactBuildOptions::default(),
        &Default::default(),
    )
    .unwrap();
    let bytes = artifact.to_bytes().unwrap();
    assert!(KbcArtifact::from_bytes(&bytes).is_ok());
    for version in [
        0,
        KBC_ARTIFACT_FORMAT_VERSION - 1,
        KBC_ARTIFACT_FORMAT_VERSION + 1,
    ] {
        let mut old = bytes.clone();
        old[4..6].copy_from_slice(&version.to_le_bytes());
        assert!(KbcArtifact::from_bytes(&old).is_err());
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(KbcArtifact::from_bytes(&trailing).is_err());
    let mut enormous_string = bytes;
    enormous_string[6..14].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(KbcArtifact::from_bytes(&enormous_string).is_err());
}

#[test]
fn artifact_host_fields_use_bound_declarations_and_exact_slot_types() {
    use crate::{
        artifact::ArtifactSectionId,
        program::{updates::fixtures::certify, verify_program},
    };
    use kagari_exec::{
        declarations::{
            host::{HostFieldPolicy, HostFieldRef},
            wire::declarations::TypeDeclarationRecord,
        },
        decode_limits::MAX_TABLE_RECORDS,
    };

    let owner = ModuleIdentity::new("game", ["state"]).unwrap();
    let root = DefinitionId::root(owner.clone()).unwrap();
    let player = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let other = root.child(DefinitionKind::HostType, "Other", 0).unwrap();
    let host = Ty::host(player.clone());
    let values = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let member =
        |name| HostFieldRef::new(player.child(DefinitionKind::Field, name, 0).unwrap()).unwrap();
    let field = member("values");
    let field_def = |name: &str| FieldDef {
        name: name.into(),
        host_policy: Some(HostFieldPolicy { readable: true }),
        visibility: Visibility::Public,
        ty: values.clone(),
        mutable: true,
    };
    let schema = |name: &str, fields| TypeDef {
        name: name.into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
        }),
        generic_params: vec![],
        bounds: vec![],
        fields,
        variants: vec![],
    };
    let schemas = [
        TypeDeclaration {
            declaration: player.clone(),
            definition: schema("Player", vec![field_def("values"), field_def("spare")]),
        },
        TypeDeclaration {
            declaration: other.clone(),
            definition: schema("Other", vec![]),
        },
    ];
    let provider = BytecodeModule {
        identity: owner,
        public_items: schemas
            .iter()
            .map(|ty| PublicItem::Type(ty.definition.clone()))
            .collect(),
        ..Default::default()
    };
    let slots = vec![
        ValueType::HostHandle,
        ValueType::HeapObject,
        ValueType::HeapObject,
    ];
    let function = BytecodeFunction {
        name: "replace".into(),
        parameter_count: 2,
        slot_count: 3,
        metadata: FunctionMetadata {
            params: slots[..2].to_vec(),
            return_type: ValueType::HeapObject,
            parameter_slots: vec![Slot::new(0), Slot::new(1)],
            roots: RootSlotLayout::from_types(&slots),
            slots,
            semantic: BytecodeSemanticSlots {
                params: [(0, host.clone()), (1, values.clone())].into(),
                result: Some(values.clone()),
                slots: [(0, host), (1, values.clone()), (2, values.clone())].into(),
                ..Default::default()
            },
            origins: (0..3)
                .map(|instruction| InstructionOrigin {
                    instruction,
                    span: Default::default(),
                    line: None,
                    column: None,
                })
                .collect(),
            ..Default::default()
        },
        instructions: vec![
            BytecodeInstruction::HostGetField {
                dst: Slot::new(2),
                receiver: Slot::new(0),
                field: HostFieldId::new(0),
            },
            BytecodeInstruction::HostSetField {
                receiver: Slot::new(0),
                field: HostFieldId::new(0),
                value: Slot::new(1),
            },
            BytecodeInstruction::Return(Some(Slot::new(2))),
        ],
        ..Default::default()
    };
    let client = BytecodeModule {
        identity: ModuleIdentity::new("game", ["ui"]).unwrap(),
        dependencies: vec![ModuleRef::new(1)],
        external_types: schemas.into(),
        host_fields: vec![field.clone(), member("spare")],
        types: vec![ValueType::HostHandle, ValueType::HeapObject],
        function_table: vec![FunctionRecord {
            id: function.id,
            identity: function.identity.clone(),
            name: function.name.clone(),
            params: function.metadata.params.clone(),
            return_type: function.metadata.return_type,
            effects: function.metadata.effects,
        }],
        functions: vec![function],
        ..Default::default()
    };
    let program = certify(BytecodeProgram {
        root: ModuleRef::new(0),
        modules: vec![client, provider],
        exports: Default::default(),
        update_evidence: updates::empty(),
    });
    let cancel = CancellationToken::default();
    let artifact = KbcArtifact::from_program(program.clone(), Default::default(), &cancel).unwrap();
    assert!(artifact.tables.sections.iter().any(|section| section.id == ArtifactSectionId::HostFields && section.record_count == 2));
    let bytes = artifact.to_bytes().unwrap();
    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    assert_eq!(decoded.header.content_hash, artifact.header.content_hash);
    assert_eq!(
        encode_program_facts(&decoded.program, &cancel).unwrap(),
        encode_program_facts(&program, &cancel).unwrap(),
    );
    let editable = decoded
        .into_verified(&Default::default(), &cancel)
        .unwrap()
        .into_bytecode()
        .into_unverified();
    let module = &editable.modules[0];
    let (reference, declaration) = module.host_field(HostFieldId::new(0)).unwrap();
    assert_eq!(reference, &field);
    assert_eq!(declaration.ty, values);
    assert!(module.host_field(HostFieldId::new(2)).is_none());
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(encode_program_facts(&program, &cancelled).is_err());

    let invalid = |reason| BytecodeVerificationError::InvalidOperation {
        function: FunctionRef::new(0),
        reason,
    };
    let verify =
        |changed: &BytecodeProgram, error| assert_eq!(verify_program(changed, &cancel), Err(error));
    let mut forged = program.clone();
    forged.modules[0].host_fields[1] = member("missing");
    verify(&forged, BytecodeVerificationError::InvalidHostFieldLayout);
    forged = program.clone();
    forged.modules[0].functions[0].instructions[0] = BytecodeInstruction::HostGetField {
        dst: Slot::new(2),
        receiver: Slot::new(0),
        field: HostFieldId::new(2),
    };
    verify(
        &forged,
        BytecodeVerificationError::InvalidHostFieldId {
            function: FunctionRef::new(0),
            field: HostFieldId::new(2),
        },
    );
    forged = program.clone();
    forged.modules[0].functions[0]
        .metadata
        .semantic
        .slots
        .insert(2, Ty::array(Box::new(Ty::builtin(BuiltinType::Bool))));
    verify(&forged, invalid("Host field value semantic type mismatch"));
    forged = program.clone();
    let facts = &mut forged.modules[0].functions[0].metadata.semantic;
    facts.params.insert(0, Ty::host(other.clone()));
    facts.slots.insert(0, Ty::host(other));
    verify(
        &forged,
        invalid("Host field receiver semantic type mismatch"),
    );

    type PolicyChange = fn(&mut FieldDef);
    let policy_cases: [(PolicyChange, &str); 3] = [
        (
            |field: &mut FieldDef| field.visibility = Visibility::Private,
            "Host field is not visible",
        ),
        (
            |field: &mut FieldDef| field.mutable = false,
            "Host field is not writable",
        ),
        (
            |field: &mut FieldDef| field.host_policy.as_mut().unwrap().readable = false,
            "Host field is not readable",
        ),
    ];
    for (change, reason) in policy_cases {
        let mut forged = program.clone();
        change(&mut forged.modules[0].external_types[0].definition.fields[0]);
        verify(&forged, invalid(reason));
    }
    // Matching physical and semantic operands do not let a client widen a
    // provider's field access in the client-side schema copy.
    forged = program.clone();
    let PublicItem::Type(definition) = &mut forged.modules[1].public_items[0] else {
        unreachable!()
    };
    definition.fields[0].visibility = Visibility::Private;
    verify(
        &forged,
        BytecodeVerificationError::InvalidHostInterface(
            "external type dependency disagrees with its defining module".into(),
        ),
    );

    // Indexed placements are disposable, but targeting a different same-typed
    // field must change canonical executable evidence.
    let mut renumbered = program.clone();
    renumbered.modules[0].host_fields.swap(0, 1);
    let instructions = &mut renumbered.modules[0].functions[0].instructions;
    for instruction in &mut instructions[..2] {
        match instruction {
            BytecodeInstruction::HostGetField { field, .. }
            | BytecodeInstruction::HostSetField { field, .. } => *field = HostFieldId::new(1),
            _ => unreachable!(),
        }
    }
    verify_program(&renumbered, &cancel).unwrap();
    forged = program.clone();
    forged.modules[0].host_fields.swap(0, 1);
    assert!(matches!(
        verify_program(&forged, &cancel),
        Err(BytecodeVerificationError::UpdateEvidence(_))
    ));

    // Locate the actual Host field table in the file-local module prefix.
    let mut cursor = Cursor::new(&bytes);
    let (_, _, modules, dependencies, schemas, fields): (
        ArtifactHeader,
        ModuleRef,
        u64,
        Vec<ModuleRef>,
        Vec<TypeDeclarationRecord>,
        u64,
    ) = codec()
        .allow_trailing_bytes()
        .deserialize_from(&mut cursor)
        .unwrap();
    assert_eq!(modules, 2);
    assert_eq!(dependencies, [ModuleRef::new(1)]);
    assert_eq!(schemas.len(), 2);
    assert_eq!(fields, 2);
    let offset = cursor.position() as usize;
    let mut oversized = bytes.clone();
    oversized[offset - 8..offset].copy_from_slice(&(MAX_TABLE_RECORDS as u64 + 1).to_le_bytes());
    assert!(
        KbcArtifact::from_bytes(&oversized)
            .unwrap_err()
            .message()
            .contains("artifact table count limit exceeded")
    );
    let mut forged = bytes;
    forged[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        KbcArtifact::from_bytes(&forged).unwrap_err().message(),
        DefinitionReferenceError::InvalidContract.to_string()
    );
}
