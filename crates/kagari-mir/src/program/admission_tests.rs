use crate::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{BasicBlock, MirFunction, MirLocal, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Constant, Instruction, MirValue, Terminator},
    program::{
        ProgramError, ProgramErrorKind, VerifiedMirProgram,
        records::MirProgram,
        updates::{empty, fixtures::evidence},
        verify_program,
    },
    verify::{MirVerificationErrorKind, verify_mir},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::ValueType,
    contracts::ContractError,
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
    },
    exec_types::{ConcreteFunctionIdentity, PublicItem},
    layout::{EnumLayout, EnumVariantLayout},
    numeric_exec::NumericConversion,
    operations::BinaryOp,
    statics::{StaticContract, StaticDescriptor},
};
use kagari_types::{
    declaration::VariantDef,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
    visibility::Visibility,
};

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
            carriers: Default::default(),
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
                parameters: Vec::new(),
                edge_arguments: Default::default(),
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

fn verify_modules(mut modules: Vec<MirModule>) -> Result<VerifiedMirProgram, ProgramError> {
    // Deliberately malformed bodies must still reach the executable verifier.
    let update_evidence = evidence(&mut modules).unwrap_or_else(|_| empty());
    verify_program(
        MirProgram {
            root: modules[0].identity.clone(),
            modules,
            exports: Default::default(),
            update_evidence,
        },
        &Default::default(),
    )
}

#[test]
fn definition_ancestor_cannot_supply_a_missing_body_owner() {
    let cancel = Default::default();
    let mut module = module("body-owner");
    verify_mir(module.clone(), &cancel).unwrap();
    let function = &mut module.functions[0];
    let root = function.instance.declaration.parent().unwrap();
    let absent = root.child(DefinitionKind::Function, "absent", 0).unwrap();
    function.instance.declaration = absent.child(DefinitionKind::Function, "main", 0).unwrap();
    assert!(matches!(
        verify_modules(vec![module]).unwrap_err().kind,
        ProgramErrorKind::Verification(error)
            if error.kind == MirVerificationErrorKind::InvalidInstance
    ));
}

#[test]
fn private_enum_payloads_require_exact_declaration_authority() {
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
    verify_modules(vec![module.clone()]).unwrap();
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
        let error = verify_modules(vec![invalid]).unwrap_err();
        assert!(
            matches!(&error.kind,
            ProgramErrorKind::Verification(error) if error.kind == MirVerificationErrorKind::InvalidPublicAbi),
            "corruption {corruption}: {error:?}"
        );
    }
}

#[test]
fn char_constants_cannot_be_used_as_numeric_values() {
    let mut module = module("char");
    let function = &mut module.functions[0];
    function.return_type = ValueType::Char;
    function.semantic.result = Some(Ty::builtin(BuiltinType::Char));
    let character = MirValue {
        temp: TempId::new(0),
        ty: ValueType::Char,
    };
    let integer = MirValue {
        temp: TempId::new(1),
        ty: ValueType::I64,
    };
    let block = &mut function.blocks[0];
    for (dst, ty, constant) in [
        (character, BuiltinType::Char, Constant::Char('\0')),
        (integer, BuiltinType::U32, Constant::I64(65)),
    ] {
        function.temps.push(MirTemp { ty: dst.ty });
        function
            .semantic
            .registers
            .insert(dst.temp.index(), Ty::builtin(ty));
        block
            .instructions
            .push(Instruction::LoadConst { dst, constant });
        block.instruction_spans.push(Default::default());
        block.instruction_scopes.push(0);
    }
    block.terminator = Some(Terminator::Return(Some(character)));
    verify_mir(module.clone(), &Default::default()).unwrap();

    let result = MirValue {
        temp: TempId::new(2),
        ty: ValueType::Char,
    };
    for (invalid_operation, result_type, reason) in [
        (
            Instruction::Binary {
                dst: result,
                op: BinaryOp::Add,
                lhs: character,
                rhs: character,
            },
            BuiltinType::Char,
            "invalid binary operand representation or unlowered short-circuit operation",
        ),
        (
            Instruction::Convert {
                dst: MirValue {
                    ty: ValueType::I64,
                    ..result
                },
                src: character,
                conversion: NumericConversion {
                    source: BuiltinType::Char,
                    target: BuiltinType::U32,
                },
            },
            BuiltinType::U32,
            "invalid numeric conversion",
        ),
        (
            Instruction::Convert {
                dst: result,
                src: integer,
                conversion: NumericConversion {
                    source: BuiltinType::U32,
                    target: BuiltinType::Char,
                },
            },
            BuiltinType::Char,
            "invalid numeric conversion",
        ),
    ] {
        let mut invalid = module.clone();
        let function = &mut invalid.functions[0];
        let dst = invalid_operation.output().unwrap();
        function.temps.push(MirTemp { ty: dst.ty });
        function
            .semantic
            .registers
            .insert(dst.temp.index(), Ty::builtin(result_type));
        function.effects = function.effects.union(invalid_operation.effects());
        let block = &mut function.blocks[0];
        block.instructions.push(invalid_operation);
        block.instruction_spans.push(Default::default());
        block.instruction_scopes.push(0);
        let error = verify_mir(invalid, &Default::default())
            .expect_err("character arithmetic or conversion was admitted");
        assert_eq!(error.instruction, Some(2), "{error:?}");
        assert_eq!(
            error.kind,
            MirVerificationErrorKind::Contract(ContractError::InvalidOperation { reason })
        );
    }
    // A valid scalar in the wrong physical domain must also reject in memory.
    module.functions[0].blocks[0].instructions[0] = Instruction::LoadConst {
        dst: character,
        constant: Constant::I64(65),
    };
    let error = verify_mir(module, &Default::default())
        .expect_err("numeric constant was admitted to a character temporary");
    assert_eq!(error.instruction, Some(0), "{error:?}");
    assert_eq!(
        error.kind,
        MirVerificationErrorKind::Contract(ContractError::TypeMismatch {
            context: "constant destination",
            expected: ValueType::I64,
            found: ValueType::Char,
        })
    );
}

#[test]
fn static_imports_require_exact_supplier_and_initializer_contracts() {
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
    verify_modules(modules.clone()).unwrap();
    for mutation in 0..4 {
        let mut invalid = modules.clone();
        match mutation {
            0 => invalid[0].module_slots[0].initializer = InstanceId::new(999),
            1 => invalid[0].functions[0].semantic.result = None,
            2 => invalid[1].dependencies.clear(),
            _ => invalid[1].module_slots[0].contract.mutable = true,
        }
        let error = verify_modules(invalid).unwrap_err();
        assert!(
            matches!(error.kind, ProgramErrorKind::InvalidGraph),
            "{mutation}: {error:?}"
        );
    }
}

#[test]
fn program_admission_rejects_out_of_bounds_control_flow() {
    let mut module = module("root");
    verify_modules(vec![module.clone()]).unwrap();
    let invalid = BlockId::new(999);
    module.functions[0].blocks[0].terminator = Some(Terminator::Jump(invalid));
    assert!(matches!(
        verify_modules(vec![module]).unwrap_err().kind,
        ProgramErrorKind::Verification(error)
            if error.kind == MirVerificationErrorKind::InvalidBlock(invalid)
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
    function
        .semantic
        .registers
        .insert(0, Ty::array(Box::new(Ty::host(host.clone()))));
    function.effects = array(host.clone()).effects();
    function.blocks[0].instructions.push(array(host));
    function.blocks[0]
        .instruction_spans
        .push(Default::default());
    function.blocks[0].instruction_scopes.push(0);
    let mut modules = vec![entry, provider, consumer, facade];
    verify_modules(modules.clone()).unwrap();

    // The provider is in the program, but only the entry module can reach it now.
    modules[3].dependencies.clear();
    verify_mir(modules[2].clone(), &cancel).unwrap();
    assert!(matches!(
        verify_modules(modules.clone()),
        Err(error) if *error.module == modules[2].identity
            && matches!(error.kind, ProgramErrorKind::Verification(ref cause)
                if cause.kind == MirVerificationErrorKind::InvalidInstance)
    ));
    let provider = modules[1].identity.clone();
    modules[3].dependencies.push(provider);

    modules[2].functions[0].blocks[0].instructions[0] = array(structure);
    let error = verify_modules(modules).expect_err("wrong-kind element was admitted");
    assert!(
        matches!(&error.kind,
            ProgramErrorKind::Verification(error) if error.instruction == Some(0) && error.kind ==
                MirVerificationErrorKind::Contract(ContractError::InvalidOperation { reason: "invalid array element type" })
        ),
        "{error:?}"
    );
}

#[test]
fn whole_program_analysis_budget_cannot_be_reset_by_splitting_modules() {
    let mut modules = (0..24)
        .map(|index| {
            let mut module = module(&format!("member{index}"));
            let function = &mut module.functions[0];
            // Keep the frame within the canonical layout byte limit. Grow the
            // analysis matrix with stores, which add points but no SSA definitions.
            function.temps = vec![
                MirTemp {
                    ty: ValueType::Unit
                };
                511
            ];
            function.locals.push(MirLocal {
                name: "sink".into(),
                ty: ValueType::Unit,
            });
            let unit = Ty::builtin(BuiltinType::Unit);
            function.semantic.locals.insert(0, unit.clone());
            function.semantic.registers.insert(0, unit);
            let value = MirValue {
                temp: TempId::new(0),
                ty: ValueType::Unit,
            };
            let store = Instruction::StoreLocal {
                local: LocalId::new(0),
                src: value,
            };
            function.effects = store.effects();
            let block = &mut function.blocks[0];
            block.instructions.push(Instruction::LoadConst {
                dst: value,
                constant: Constant::Unit,
            });
            block.instructions.resize(16_384, store);
            block.instruction_spans = vec![Default::default(); block.instructions.len()];
            block.instruction_scopes = vec![0; block.instructions.len()];
            module
        })
        .collect::<Vec<_>>();
    verify_modules(vec![modules[0].clone()]).unwrap();
    modules[0].dependencies = modules
        .iter()
        .skip(1)
        .map(|module| module.identity.clone())
        .collect();
    let root = modules[0].identity.clone();
    let error =
        verify_modules(modules).expect_err("program exceeded the aggregate analysis budget");
    assert_ne!(*error.module, root, "{error:?}");
    assert!(
        matches!(&error.kind, ProgramErrorKind::Verification(error) if matches!(error.kind,
            MirVerificationErrorKind::Limit { resource: "MIR analysis state bytes", .. }
        )),
        "{error:?}"
    );
}
