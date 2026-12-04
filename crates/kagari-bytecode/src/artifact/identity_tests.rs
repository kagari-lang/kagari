//! Scope, verification evidence and canonical file boundaries of executable metadata.
use crate::{
    artifact::{
        ArtifactBuildOptions, ArtifactHeader, ArtifactValidationError, KBC_ARTIFACT_FORMAT_VERSION,
        KbcArtifact, MAX_ARTIFACT_BYTES, MAX_ARTIFACT_MODULES, encode_program_facts,
        wire::instruction::BytecodeInstructionRecord,
    },
    instruction::{BytecodeInstruction, Slot},
    module::{
        BytecodeFunction, BytecodeModule, FunctionMetadata, FunctionRecord, InstructionOrigin,
        RootSlotLayout,
    },
    program::{BytecodeProgram, ModuleRef, updates, verified::VerifiedBytecodeProgram},
    verifier::BytecodeVerificationError,
};
use bincode::{DefaultOptions, Options};
use kagari_abi::representation::ValueType;
use kagari_common::identity::definition::DefinitionId;
use kagari_common::identity::wire::PortableDefinitionTable;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, references::DefinitionReferenceError},
};
use kagari_contract::{
    effects::EffectSet,
    ids::FunctionRef,
    layout::{StructFieldLayout, StructLayout},
    types::{PublicItem, TraitContract},
};
use kagari_types::{
    declaration::{
        FieldDef, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
    },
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
fn retired_instruction_tag_is_rejected_without_renumbering_make_range() {
    let encoding = PortableDefinitionTable::encode([]).unwrap();
    let instruction = BytecodeInstruction::MakeRange {
        dst: Slot::new(0),
        start: Some(Slot::new(1)),
        end: None,
        ty: Ty::Range(Box::new(Ty::Builtin(BuiltinType::I32)), RangeKind::From),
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
                && ty == Ty::Range(Box::new(Ty::Builtin(BuiltinType::I32)), RangeKind::From)
    ));

    let retired: BytecodeInstructionRecord = codec().deserialize(&11u32.to_le_bytes()).unwrap();
    assert!(codec().serialize(&retired).is_err());
    assert!(matches!(
        retired.decode(&decoding, &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    ));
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
            7 => module.private_types[0].definition.fields[0].ty = Ty::Builtin(BuiltinType::Bool),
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
                let invalid_application = Ty::Struct(NominalTy {
                    declaration: leaf.clone(),
                    arguments: vec![Ty::Builtin(BuiltinType::I32)],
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
    assert!(verified.portable_mir().is_none());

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
            path_access: PathAccess::None,
        }),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    // No element values or destination semantic facts can independently reject the operand.
    let array = |declaration| BytecodeInstruction::MakeArray {
        dst: Slot::new(0),
        element: Ty::Host(declaration),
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
fn artifact_preserves_portable_virtual_path_declarations() {
    use crate::{program::updates::fixtures::certify, verifier::verify_module};
    use kagari_contract::{
        native_import::NativeImport,
        types::{
            ConcreteFunctionIdentity,
            named::{NamedContract, NamedDeclaration},
        },
    };
    use kagari_types::{
        callable::{CallableImplementation, Signature},
        declaration::{
            FnDecl, NativeDeclaration, Param, TypeDeclaration, TypeDef, TypeDefKind,
            host::{
                HostCallPolicy, HostPassingStyle, HostReflectionPolicy, HostTypeOwnership,
                HostTypePolicy, PathAccess,
            },
            path::{
                HostPathDeclaration, HostPathSegmentDeclaration, HostVirtualSegmentDeclaration,
                NativePathOperation, NativePathOperationKind,
            },
            wire::declarations::TypeDeclarationRecord,
        },
        scalar::BuiltinType,
    };
    let identity = ModuleIdentity::new("game", ["state"]).unwrap();
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let root = owner.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let path = HostPathDeclaration {
        root: root.clone(),
        segments: vec![HostPathSegmentDeclaration::Virtual(
            HostVirtualSegmentDeclaration {
                name: "preview".into(),
                result: Ty::Builtin(BuiltinType::I32),
                access: PathAccess::ReadOnly,
            },
        )],
        access: PathAccess::ReadOnly,
        schema_epoch: 1,
    };
    let mut module = BytecodeModule {
        identity,
        ..Default::default()
    };
    module.external_types.push(TypeDeclaration {
        declaration: root.clone(),
        definition: TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
                path_access: PathAccess::ReadOnly,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    });
    module.public_items.push(PublicItem::Type(
        module.external_types[0].definition.clone(),
    ));
    module.path_declarations.push(path.clone());
    let declaration = owner.child(DefinitionKind::Function, "preview", 0).unwrap();
    let function = FnDecl {
        name: "preview".into(),
        implementation: CallableImplementation::Native(declaration.clone()),
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: Some(HostCallPolicy {
            passing: vec![HostPassingStyle::Owned],
            effects: Default::default(),
        }),
        params: vec![Param {
            name: "player".into(),
            ty: Ty::Host(root.clone()),
            mutable: false,
        }],
        return_type: Ty::Builtin(BuiltinType::I32),
    };
    module.native_imports.push(NativeImport {
        binding: declaration.clone(),
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: declaration.clone(),
            arguments: vec![],
        },
        signature: Signature {
            params: vec![Ty::Host(root)],
            result: function.return_type.clone(),
        },
        generic: None,
        receiver_access: None,
        result_adapter: None,
        requirements: vec![],
        callables: vec![],
    });
    module.named_declarations.push(NamedDeclaration {
        declaration: declaration.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(function.clone()),
    });
    module.native_declarations.push(NativeDeclaration {
        declaration,
        function,
        concrete_result: None,
        callable_requirements: vec![],
        path_operation: Some(NativePathOperation {
            kind: NativePathOperationKind::Read,
            path: path.clone(),
        }),
    });
    let artifact = KbcArtifact::from_program(
        certify(BytecodeProgram {
            update_evidence: crate::program::updates::empty(),
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![module],
        }),
        ArtifactBuildOptions::default(),
        &Default::default(),
    )
    .unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let actor = &decoded.program.modules[0];
    assert_eq!(
        actor.native_declarations[0]
            .path_operation
            .as_ref()
            .unwrap()
            .path,
        actor.path_declarations[0]
    );
    // No path opcode references this requirement. Replacing it by an otherwise
    // valid path for the same root and result must still fail import verification.
    let mut forged = actor.clone();
    forged.path_declarations[0].schema_epoch += 1;
    assert_eq!(
        verify_module(&forged, &Default::default()),
        Err(BytecodeVerificationError::InvalidPathLayout)
    );
    forged.path_declarations.clear();
    assert_eq!(
        verify_module(&forged, &Default::default()),
        Err(BytecodeVerificationError::InvalidPathLayout)
    );
    let decoded_path = &decoded.program.modules[0].path_declarations[0];
    assert_eq!(decoded_path.root, path.root);
    assert_eq!(decoded_path.schema_epoch, path.schema_epoch);
    assert_eq!(decoded.to_bytes().unwrap(), artifact.to_bytes().unwrap());
    assert_eq!(decoded.header.content_hash, artifact.header.content_hash);
    assert_eq!(
        encode_program_facts(&artifact.program, &Default::default()).unwrap(),
        encode_program_facts(&decoded.program, &Default::default()).unwrap(),
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(encode_program_facts(&artifact.program, &cancelled).is_err());
    let verified = decoded
        .into_verified(&Default::default(), &Default::default())
        .unwrap();
    let editable = verified.into_bytecode().into_unverified();
    assert_eq!(editable.modules[0].path_declarations[0], path);

    // Corrupt a file-local reference in a current envelope; decoding cannot turn
    // it into a trusted process identity or silently fall back to a path.
    let bytes = artifact.to_bytes().unwrap();
    // Read the actual shared-schema prefix to locate this fixture's first path.
    // Its header and module references have the real codec types; counts are
    // asserted so a schema change cannot accidentally corrupt a different field.
    let mut cursor = Cursor::new(&bytes);
    let (_, _, modules, dependencies, schemas, paths): (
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
    assert_eq!(modules, 1);
    assert!(dependencies.is_empty());
    assert_eq!(schemas.len(), 1);
    assert_eq!(paths, 1);
    let reference_offset = cursor.position() as usize;
    let mut forged = bytes;
    forged[reference_offset..reference_offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(KbcArtifact::from_bytes(&forged).is_err());
}
