use super::{
    ProgramRecord, calls::CallTargetRecord, function::MirModuleRecord,
    instruction::InstructionRecord,
};
use crate::{
    codec::{Header, MirCodecError, decode_program, encode_program, options},
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{BasicBlock, MirFunction, MirModule, MirTemp},
    ids::{BlockId, InstanceId, TempId},
    instruction::{CallTarget, Constant, Instruction, MirValue, RuntimeHelper, Terminator},
    program::{ProgramErrorKind, records::MirProgram, verify_program},
    verify::{MirVerificationErrorKind, verify_mir},
};
use bincode::Options;
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError,
    references::DefinitionReferences, wire::PortableDefinitionTable,
};
use kagari_exec::{
    abi::representation::ValueType,
    contracts::ContractError,
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
    },
    exec_types::{ConcreteFunctionIdentity, PublicItem},
    exports::wire::ProgramExportsRecord,
    layout::{EnumLayout, EnumVariantLayout},
    numeric_exec::NumericConversion,
    operations::BinaryOp,
    statics::{StaticContract, StaticDescriptor},
    updates::{limits::Budget, wire::UpdateEvidenceRecord},
};
use kagari_types::{
    declaration::VariantDef,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
    visibility::Visibility,
};
use std::collections::HashSet;

fn module(name: &str) -> MirModule {
    let identity = ModuleIdentity::single_file(name);
    let root = DefinitionId::root(identity.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "main", 0).unwrap();
    MirModule {
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        identity,
        source_name: String::new(),
        module_slots: vec![],
        abi: Default::default(),
        functions: vec![MirFunction {
            semantic: Default::default(),
            id: InstanceId::new(0),
            instance: ConcreteFunctionIdentity {
                generated: None,
                declaration,
                arguments: vec![],
            },
            name: "main".into(),
            params: vec![],
            return_type: ValueType::Unit,
            locals: vec![],
            temps: vec![],
            blocks: vec![BasicBlock {
                instructions: vec![],
                instruction_spans: vec![],
                instruction_scopes: vec![],
                terminator: Some(Terminator::Return(None)),
                terminator_span: Some(Default::default()),
                terminator_scope: Some(0),
            }],
            entry: BlockId::new(0),
            effects: Default::default(),
            debug: MirFunctionDebugMetadata {
                lexical_scopes: vec![MirLexicalScope {
                    parent: None,
                    local: None,
                }],
                ..Default::default()
            },
        }],
    }
}

// Test-only access to the real file records permits malformed semantic facts
// without exposing an unverified encoder through the production codec API.
fn forged(modules: &[MirModule]) -> Vec<u8> {
    let cancel = Default::default();
    let mut modules = modules.to_vec();
    // Malformed extraction inputs are intentional on this unverified encoder route.
    // Successful fixtures carry real evidence; malformed ones still cross all
    // ordinary executable validation before the mandatory evidence boundary.
    let update_evidence = crate::program::updates::fixtures::evidence(&mut modules)
        .unwrap_or_else(|_| crate::program::updates::empty());
    let mut references = HashSet::new();
    let mut visit = |id: &DefinitionId| {
        references.insert(id.clone());
        Ok(())
    };
    modules.visit_definition_ids(&mut visit, &cancel).unwrap();
    update_evidence
        .visit_definition_ids(&mut visit, &cancel)
        .unwrap();
    let encoding = PortableDefinitionTable::encode(&references).unwrap();
    let record = ProgramRecord {
        root: modules[0].identity.clone(),
        modules: modules
            .iter()
            .map(|module| MirModuleRecord::encode(module, &encoding, &cancel).unwrap())
            .collect(),
        exports: ProgramExportsRecord::encode(&Default::default(), &encoding, &cancel).unwrap(),
        update_evidence: UpdateEvidenceRecord::encode(
            &update_evidence,
            &encoding,
            &mut Budget::new(Default::default(), &cancel).unwrap(),
        )
        .unwrap(),
        definitions: encoding.table,
    };
    options().serialize(&(Header::current(), record)).unwrap()
}

#[test]
fn retired_instruction_tag_is_rejected_without_renumbering_make_range() {
    let encoding = PortableDefinitionTable::encode([]).unwrap();
    let instruction = Instruction::MakeRange {
        dst: MirValue {
            temp: TempId::new(0),
            ty: ValueType::HeapObject,
        },
        start: Some(MirValue {
            temp: TempId::new(1),
            ty: ValueType::I32,
        }),
        end: None,
        ty: Ty::range(Box::new(Ty::builtin(BuiltinType::I32)), RangeKind::From),
    };
    let cancel = Default::default();
    let record = InstructionRecord::encode(&instruction, &encoding, &cancel).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let bytes = options().serialize(&record).unwrap();
    assert_eq!(bytes[..4], 14u32.to_le_bytes());
    let decoded: InstructionRecord = options().deserialize(&bytes).unwrap();
    assert!(matches!(
        decoded.decode(&decoding, &cancel).unwrap(),
        Instruction::MakeRange { dst, start: Some(start), end: None, ty }
            if dst.temp == TempId::new(0) && dst.ty == ValueType::HeapObject
                && start.temp == TempId::new(1) && start.ty == ValueType::I32
                && ty == Ty::range(Box::new(Ty::builtin(BuiltinType::I32)), RangeKind::From)));

    let retired: InstructionRecord = options().deserialize(&13u32.to_le_bytes()).unwrap();
    assert!(options().serialize(&retired).is_err());
    assert!(matches!(
        retired.decode(&decoding, &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    ));
}

#[test]
fn dynamic_call_wire_tag_survives_retired_reflection_helpers() {
    let encoding = PortableDefinitionTable::encode([]).unwrap();
    let cancel = Default::default();
    let target = CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall);
    let record = CallTargetRecord::encode(&target, &encoding, &cancel).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let bytes = [7, 0, 0, 0, 4, 0, 0, 0];
    assert_eq!(options().serialize(&record).unwrap(), bytes);
    let decoded: CallTargetRecord = options().deserialize(&bytes).unwrap();
    assert!(matches!(
        decoded.decode(&decoding, &cancel).unwrap(),
        CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall)
    ));

    let retired: CallTargetRecord = options().deserialize(&[7, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    assert!(options().serialize(&retired).is_err());
    assert!(matches!(
        retired.decode(&decoding, &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    ));
}

#[test]
fn wire_ancestor_cannot_supply_a_missing_body_owner() {
    let cancel = Default::default();
    let mut module = module("body-owner");
    verify_mir(module.clone(), &cancel).unwrap();
    let function = &mut module.functions[0];
    let root = function.instance.declaration.parent().unwrap();
    let absent = root.child(DefinitionKind::Function, "absent", 0).unwrap();
    function.instance.declaration = absent.child(DefinitionKind::Function, "main", 0).unwrap();
    let bytes = forged(&[module]);
    let error = decode_program(&bytes, &cancel).unwrap_err();
    assert!(matches!(
        error,
        MirCodecError::Verification(error)
            if matches!(error.kind, ProgramErrorKind::Verification(ref cause)
                if cause.kind == MirVerificationErrorKind::InvalidInstance)
    ));
}

#[test]
fn private_types_codec_checks_enum_payloads_without_exporting_the_declaration() {
    let mut module = module("private-enum");
    module.functions.clear();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let choice = root.child(DefinitionKind::Enum, "Choice", 0).unwrap();
    let variant = choice.child(DefinitionKind::Variant, "Value", 0).unwrap();
    let parameter = GenericParam {
        owner: (&choice).into(),
        position: 0,
    };
    let cell = root.child(DefinitionKind::Struct, "Cell", 0).unwrap();
    let payload = Ty::structure(NominalTy {
        declaration: cell.clone(),
        arguments: vec![parameter.as_type()],
        associated_types: Default::default(),
    });
    module.abi.private_types.push(TypeDeclaration {
        declaration: choice.clone(),
        definition: TypeDef {
            name: "Choice".into(),
            kind: TypeDefKind::Enum,
            generic_params: vec![parameter.clone()],
            bounds: vec![],
            fields: vec![],
            variants: vec![VariantDef {
                name: "Value".into(),
                reports_failure: false,
                shape: Default::default(),
                payload: vec![payload.clone()],
            }],
        },
    });
    module.abi.private_types.push(TypeDeclaration {
        definition: TypeDef {
            name: "Cell".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![GenericParam {
                owner: (&cell).into(),
                position: 0,
            }],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
        declaration: cell,
    });
    module.enumerations.push(EnumLayout {
        declaration: choice.clone(),
        arguments: vec![parameter.as_type()],
        variants: vec![EnumVariantLayout {
            declaration: variant,
            reports_failure: false,
            shape: Default::default(),
            payload: vec![payload.clone()],
        }],
    });
    let bytes = forged(&[module.clone()]);
    let decoded = decode_program(&bytes, &Default::default()).unwrap();
    let owner = &decoded.modules()[0];
    assert!(owner.abi.public_items.is_empty());
    assert!(owner.external_types.is_empty());
    assert!(owner.structures.is_empty());
    assert_eq!(owner.abi.private_types.len(), 2);
    let definition = &owner.abi.private_types[0];
    assert_eq!(
        definition.definition.generic_params[0].owner.authored(),
        Some(&definition.declaration)
    );
    assert_eq!(definition.definition.variants[0].payload[0], payload);
    assert_eq!(owner.enumerations[0].variants[0].payload[0], payload);
    assert_eq!(
        encode_program(&decoded, &Default::default()).unwrap(),
        bytes
    );
    for corruption in 0..5 {
        let mut invalid = module.clone();
        match corruption {
            0 => {
                invalid.abi.private_types[0].definition.variants[0].payload[0] =
                    Ty::builtin(BuiltinType::Bool)
            }
            1 => invalid.abi.private_types[0].definition.variants[0].reports_failure = true,
            2 => invalid.abi.private_types[0].definition.variants[0].name = "Other".into(),
            3 => {
                invalid.enumerations[0].arguments[0] = Ty::parameter(GenericParam {
                    owner: (&root).into(),
                    position: 0,
                })
            }
            // Consistency between the layout and its template is not origin authority.
            4 => {
                invalid.abi.private_types[0].definition.variants[0].reports_failure = true;
                invalid.enumerations[0].variants[0].reports_failure = true;
            }
            _ => unreachable!(),
        }
        let error = decode_program(&forged(&[invalid]), &Default::default()).unwrap_err();
        assert!(
            matches!(&error, MirCodecError::Verification(error) if matches!(&error.kind,
            ProgramErrorKind::Verification(error) if error.kind == MirVerificationErrorKind::InvalidPublicAbi)),
            "corruption {corruption}: {error:?}"
        );
    }
}

#[test]
fn char_codec_roundtrips_scalar_endpoints_and_rejects_invalid_payloads() {
    let mut module = module("char");
    let function = &mut module.functions[0];
    function.return_type = ValueType::Char;
    function.semantic.result = Some(Ty::builtin(BuiltinType::Char));
    function
        .semantic
        .registers
        .insert(0, Ty::builtin(BuiltinType::Char));
    function.temps.push(MirTemp {
        ty: ValueType::Char,
    });
    let value = MirValue {
        temp: TempId::new(0),
        ty: ValueType::Char,
    };
    let block = &mut function.blocks[0];
    block.instructions.push(Instruction::LoadConst {
        dst: value,
        constant: Constant::Char('\0'),
    });
    block.instruction_spans.push(Default::default());
    block.instruction_scopes.push(0);
    block.terminator = Some(Terminator::Return(Some(value)));
    for scalar in ['\0', '\u{d7ff}', '\u{e000}', '🙂', '\u{10ffff}'] {
        module.functions[0].blocks[0].instructions[0] = Instruction::LoadConst {
            dst: value,
            constant: Constant::Char(scalar),
        };
        let bytes = forged(&[module.clone()]);
        let decoded = decode_program(&bytes, &Default::default()).unwrap();
        assert!(matches!(
            &decoded.modules()[0].functions[0].blocks[0].instructions[0],
            Instruction::LoadConst { constant: Constant::Char(found), .. } if *found == scalar
        ));
        assert_eq!(
            bytes,
            encode_program(&decoded, &Default::default()).unwrap()
        );
    }
    // Serde char uses canonical UTF-8, not an integer with unchecked high bits.
    let bytes = forged(&[module.clone()]);
    let needle = options().serialize(&Constant::Char('\u{10ffff}')).unwrap();
    let positions: Vec<_> = bytes
        .windows(needle.len())
        .enumerate()
        .filter_map(|(index, window)| (window == needle).then_some(index))
        .collect();
    // The executable and its canonical/actual evidence each retain the constant.
    assert_eq!(positions.len(), 3);
    for payload in [
        &[0xed, 0xa0, 0x80][..],         // U+D800 surrogate
        &[0xf4, 0x90, 0x80, 0x80],       // U+110000
        &[0xc0, 0x80],                   // overlong NUL
        &[0xf8, 0x80, 0x80, 0x80, 0x80], // oversized scalar
    ] {
        // Modules precede evidence in ProgramRecord: mutate the executable char.
        let mut invalid = bytes.clone();
        let start = positions[0] + 4; // appended enum tag, followed by UTF-8
        invalid.splice(start..positions[0] + needle.len(), payload.iter().copied());
        assert!(matches!(
            decode_program(&invalid, &Default::default()),
            Err(MirCodecError::Encoding(_))
        ));
    }
    for invalid_operation in [
        Instruction::Binary {
            dst: value,
            op: BinaryOp::Add,
            lhs: value,
            rhs: value,
        },
        Instruction::Convert {
            dst: value,
            src: value,
            conversion: NumericConversion {
                source: BuiltinType::Char,
                target: BuiltinType::U32,
            },
        },
        Instruction::Convert {
            dst: value,
            src: value,
            conversion: NumericConversion {
                source: BuiltinType::U32,
                target: BuiltinType::Char,
            },
        },
    ] {
        let mut invalid = module.clone();
        let block = &mut invalid.functions[0].blocks[0];
        block.instructions.push(invalid_operation);
        block.instruction_spans.push(Default::default());
        block.instruction_scopes.push(0);
        assert!(matches!(
            decode_program(&forged(&[invalid]), &Default::default()),
            Err(MirCodecError::Verification(_))
        ));
    }
    // A valid scalar in the wrong physical domain must also reject in memory.
    module.functions[0].blocks[0].instructions[0] = Instruction::LoadConst {
        dst: value,
        constant: Constant::I64(65),
    };
    assert!(verify_mir(module, &Default::default(),).is_err());
}

#[test]
fn codec_preserves_static_identity_supplier_and_hidden_initializer_contract() {
    let mut owner = module("owner");
    let root = DefinitionId::root(owner.identity.clone()).unwrap();
    let contract = StaticContract {
        declaration: root.child(DefinitionKind::Static, "state", 0).unwrap(),
        supplier: owner.identity.clone(),
        name: "state".into(),
        ty: Ty::builtin(BuiltinType::Unit),
        mutable: false,
        visibility: Visibility::Public,
    };
    owner.functions[0].instance.declaration = contract.declaration.clone();
    owner.functions[0].semantic.result = Some(contract.ty.clone());
    owner.module_slots.push(StaticDescriptor {
        contract: contract.clone(),
        initializer: InstanceId::new(0),
    });
    owner.abi.public_items.push(PublicItem::Static(contract));
    let mut importer = module("importer");
    importer.dependencies.push(owner.identity.clone());
    importer.module_slots = owner.module_slots.clone();
    owner.dependencies.push(importer.identity.clone());
    verify_mir(owner.clone(), &Default::default()).unwrap();
    let modules = vec![owner, importer];
    let decoded = decode_program(&forged(&modules), &Default::default()).unwrap();
    let records = decoded.into_unverified();
    let descriptor = &records.modules[0].module_slots[0];
    assert_eq!(descriptor.contract.supplier, modules[0].identity);
    assert_eq!(
        descriptor.contract.declaration,
        modules[0].module_slots[0].contract.declaration
    );
    assert_eq!(descriptor, &records.modules[1].module_slots[0]);
    assert_eq!(
        records.modules[0].functions[descriptor.initializer.index()]
            .instance
            .declaration,
        descriptor.contract.declaration
    );
    for mutation in 0..4 {
        let mut invalid = modules.clone();
        match mutation {
            0 => invalid[0].module_slots[0].initializer = InstanceId::new(999),
            1 => invalid[0].functions[0].semantic.result = None,
            2 => invalid[1].dependencies.clear(),
            _ => invalid[1].module_slots[0].contract.mutable = true,
        }
        assert!(
            decode_program(&forged(&invalid), &Default::default()).is_err(),
            "static contract mutation {mutation}"
        );
        if mutation < 2 {
            assert!(verify_mir(invalid[0].clone(), &Default::default()).is_err());
        }
    }
}

#[test]
fn codec_rejects_forged_control_flow_instead_of_accepting_serialized_proof() {
    let mut module = module("root");
    verify_program(
        crate::program::updates::fixtures::certify(MirProgram {
            update_evidence: crate::program::updates::empty(),
            root: module.identity.clone(),
            modules: vec![module.clone()],
            exports: Default::default(),
        }),
        &Default::default(),
    )
    .unwrap();
    module.functions[0].blocks[0].terminator = Some(Terminator::Jump(BlockId::new(999)));
    assert!(matches!(
        decode_program(&forged(&[module]), &Default::default()),
        Err(MirCodecError::Verification(error)) if matches!(error.kind,
            ProgramErrorKind::Verification(ref error)
                if error.kind == MirVerificationErrorKind::InvalidBlock(BlockId::new(999)))
    ));
}

#[test]
fn source_free_array_elements_require_exact_host_identity_in_consumer_closure() {
    let cancel = Default::default();
    let mut entry = module("entry");
    let mut provider = module("host-provider");
    let mut consumer = module("array-element");
    let mut facade = module("facade");
    entry.dependencies = vec![consumer.identity.clone(), provider.identity.clone()];
    consumer.dependencies.push(facade.identity.clone());
    facade.dependencies.push(provider.identity.clone());
    let root = DefinitionId::root(provider.identity.clone()).unwrap();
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
    consumer.external_types.push(TypeDeclaration {
        declaration: host.clone(),
        definition: definition.clone(),
    });
    provider.abi.public_items.push(PublicItem::Type(definition));
    // No element values or destination semantic facts can independently reject the operand.
    let array = |declaration| Instruction::MakeArray {
        dst: MirValue {
            temp: TempId::new(0),
            ty: ValueType::HeapObject,
        },
        element: Ty::host(declaration),
        elements: Default::default(),
    };
    let function = &mut consumer.functions[0];
    function.temps.push(MirTemp {
        ty: ValueType::HeapObject,
    });
    function.effects = array(host.clone()).effects();
    function.blocks[0].instructions.push(array(host));
    function.blocks[0]
        .instruction_spans
        .push(Default::default());
    function.blocks[0].instruction_scopes.push(0);
    let mut modules = [entry, provider, consumer, facade];
    decode_program(&forged(&modules), &cancel).unwrap();

    // The provider and its exact declaration are still in the program and in
    // the wire table, but only the entry module can reach it now.
    modules[3].dependencies.clear();
    verify_mir(modules[2].clone(), &cancel).unwrap();
    assert!(matches!(
        decode_program(&forged(&modules), &cancel),
        Err(MirCodecError::Verification(error)) if *error.module == modules[2].identity
            && matches!(error.kind, ProgramErrorKind::Verification(ref cause)
                if cause.kind == MirVerificationErrorKind::InvalidInstance)
    ));
    let provider = modules[1].identity.clone();
    modules[3].dependencies.push(provider);

    modules[2].functions[0].blocks[0].instructions[0] = array(structure);
    let Err(error) = decode_program(&forged(&modules), &cancel) else {
        panic!("wrong-kind element was admitted");
    };
    assert!(
        matches!(&error, MirCodecError::Verification(error) if matches!(&error.kind,
            ProgramErrorKind::Verification(error) if error.instruction == Some(0) && error.kind ==
                MirVerificationErrorKind::Contract(ContractError::InvalidOperation { reason: "invalid array element type" })
        )),
        "{error:?}"
    );
}

#[test]
fn whole_program_analysis_budget_cannot_be_reset_by_splitting_modules() {
    let mut modules = (0..24)
        .map(|index| {
            let mut module = module(&format!("member{index}"));
            let function = &mut module.functions[0];
            // Keep each canonical layout operand within its evidence byte limit;
            // grow point count instead to exhaust the aggregate analysis matrix.
            function.temps = vec![
                MirTemp {
                    ty: ValueType::Unit
                };
                512
            ];
            let block = &mut function.blocks[0];
            block.instructions = vec![
                Instruction::LoadConst {
                    dst: MirValue {
                        temp: TempId::new(0),
                        ty: ValueType::Unit
                    },
                    constant: Constant::Unit,
                };
                16_384
            ];
            block.instruction_spans = vec![Default::default(); 16_384];
            block.instruction_scopes = vec![0; 16_384];
            module
        })
        .collect::<Vec<_>>();
    verify_program(
        crate::program::updates::fixtures::certify(MirProgram {
            update_evidence: crate::program::updates::empty(),
            root: modules[0].identity.clone(),
            modules: vec![modules[0].clone()],
            exports: Default::default(),
        }),
        &Default::default(),
    )
    .unwrap();
    modules[0].dependencies = modules
        .iter()
        .skip(1)
        .map(|module| module.identity.clone())
        .collect();
    let error = decode_program(&forged(&modules), &Default::default()).unwrap_err();
    assert!(
        matches!(error, MirCodecError::Verification(error) if matches!(error.kind,
            ProgramErrorKind::Verification(ref error) if matches!(error.kind,
                MirVerificationErrorKind::Limit { resource: "MIR analysis state bytes", .. }
            )
        ))
    );
}
