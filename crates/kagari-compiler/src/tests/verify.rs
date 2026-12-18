use crate::tests::common;
use crate::tests::common::lower_root;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactProgram, ConstantOperand},
    verify::{VerifiedCompactProgram, VerifyError},
    word::{Opcode, Operands, encode},
};
use kagari_exec::{
    abi::representation::ValueType,
    contracts::ContractError,
    declarations::{FieldDef, TypeDefKind},
    effects::EffectSet,
    exec_types::PublicItem,
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout, local_enum_abi_matches, local_struct_abi_matches},
    operations::BinaryOp,
    type_wire::identity::PortableTypes,
};
use kagari_mir::{
    function::{BasicBlock, MirModule, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{CallTarget, Instruction, MirValue, Terminator},
    program::{ProgramErrorKind, records::MirProgram, verify_program as verify_mir_program},
    verify::{MirVerificationErrorKind as Error, verify_mir},
};
use kagari_types::{
    declaration::VariantDef,
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::slice;

fn raw(source: &str) -> MirModule {
    lower_root(&common::program_ok(source), &Default::default())
        .unwrap()
        .into_unverified()
}

fn local_struct<'a>(module: &'a mut MirModule, name: &str) -> &'a mut StructLayout {
    module
        .structures
        .iter_mut()
        .find(|layout| {
            layout.declaration.module() == &module.identity
                && layout.declaration.name() == Some(name)
        })
        .expect("fixture struct layout")
}

#[test]
fn integer_constants_must_match_semantic_range_and_representation() {
    for (source, invalid) in [
        ("fn main() -> i8 { 1i8 }", ConstantOperand::I32(128)),
        ("fn main() -> u8 { 1u8 }", ConstantOperand::I64(256)),
        ("fn main() -> u8 { 1u8 }", ConstantOperand::I64(-1)),
        ("fn main() -> u64 { 1u64 }", ConstantOperand::I64(1)),
    ] {
        let mut product = common::compact_ok(source);
        let constant = &mut product.modules[product.root.index()].constants[0];
        constant.value = invalid;
        assert!(
            matches!(
                VerifiedCompactProgram::new(product, &Default::default()),
                Err(VerifyError::InvalidProduct(_))
            ),
            "{source}"
        );
    }
}

#[test]
fn unused_public_enum_templates_validate_parameter_ownership_and_position() {
    let mut original = common::compact_ok("pub enum Packet<T> { Data(T) } fn main() {}");
    let module = &mut original.modules[original.root.index()];
    let PublicItem::Type(template) = &module.contract.public_items[0] else {
        unreachable!()
    };
    let declaration = template.generic_params[0]
        .owner
        .authored()
        .expect("authored Packet binder")
        .clone();
    // Rule out layout matching as the reason for rejecting a bad binder.
    module
        .enumerations
        .retain(|layout| layout.declaration != declaration);
    VerifiedCompactProgram::new(original.clone(), &Default::default()).unwrap();
    for foreign_owner in [false, true] {
        let mut bytecode = original.clone();
        let PublicItem::Type(template) = &mut bytecode.modules[bytecode.root.index()]
            .contract
            .public_items[0]
        else {
            unreachable!()
        };
        let mut kind = template.variants[0].payload[0].kind().clone();
        let TyKind::Parameter(GenericParam { owner, position }) = &mut kind else {
            unreachable!()
        };
        if foreign_owner {
            let mut declaration = owner.authored().expect("authored payload binder").clone();
            common::edit_definition(&mut declaration, |module, _| {
                *module = module.child("foreign").unwrap()
            });
            *owner = declaration.into();
        } else {
            *position = 1;
        }
        template.variants[0].payload[0] = Ty::new(kind);
        assert!(matches!(
            VerifiedCompactProgram::new(bytecode, &Default::default()),
            Err(VerifyError::InvalidProduct(_))
        ));
    }
}

#[test]
fn layout_templates_require_scoped_instruction_arguments() {
    for source in [
        "struct Cell<T> { val value: T } fn main() { val c = Cell { value: 1 }; }",
        "enum Packet<T> { Data(T) } fn main() { val p = Packet::Data(1); }",
    ] {
        let mut product = common::compact_ok(source);
        let module = &mut product.modules[product.root.index()];
        let (declaration, arguments) = if let Some(layout) = module
            .structures
            .iter_mut()
            .find(|layout| layout.declaration.module() == &module.identity)
        {
            (&layout.declaration, &mut layout.arguments)
        } else {
            let layout = module
                .enumerations
                .iter_mut()
                .find(|layout| layout.declaration.module() == &module.identity)
                .unwrap();
            (&layout.declaration, &mut layout.arguments)
        };
        arguments[0] = Ty::parameter(GenericParam {
            owner: declaration.into(),
            position: 0,
        });
        assert!(
            matches!(
                VerifiedCompactProgram::new(product, &Default::default()),
                Err(VerifyError::InvalidProduct(_))
            ),
            "{source}"
        );
    }
}

#[test]
fn applied_nominal_abi_preserves_arguments_and_cannot_bind_to_a_bare_layout() {
    let source = "pub struct Point {} pub enum Event { Data(Point) } fn main() -> Event { Event::Data(Point {}) }";
    let mut module = raw(source);
    let enumeration = module
        .enumerations
        .iter()
        .position(|layout| *layout.declaration.module() == module.identity)
        .unwrap();
    let declaration = local_struct(&mut module, "Point").declaration.clone();
    let nominal = NominalTy {
        associated_types: Default::default(),
        declaration: declaration.clone(),
        arguments: vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))],
    };
    let encoded = Ty::structure(nominal);
    let expected = Ty::structure(NominalTy {
        associated_types: Default::default(),
        declaration,
        arguments: vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))],
    });
    assert_eq!(encoded, expected);
    let portable = PortableTypes::encode(slice::from_ref(&encoded), &Default::default()).unwrap();
    let bytes = bincode::serialize(&portable).unwrap();
    let decoded = bincode::deserialize::<PortableTypes>(&bytes)
        .unwrap()
        .decode(&Default::default())
        .unwrap();
    assert_eq!(decoded.as_slice(), slice::from_ref(&encoded));
    let bare = &module.enumerations[enumeration].variants[0].payload[0];
    assert_ne!(
        bytes,
        bincode::serialize(
            &PortableTypes::encode(slice::from_ref(bare), &Default::default()).unwrap()
        )
        .unwrap()
    );
    module.enumerations[enumeration].variants[0].payload[0] = encoded.clone();
    assert_eq!(reject(module), Error::InvalidEnumLayout);
    let mut product = common::compact_ok(source);
    let member = &mut product.modules[product.root.index()];
    member
        .enumerations
        .iter_mut()
        .find(|layout| layout.declaration.module() == &member.identity)
        .unwrap()
        .variants[0]
        .payload[0] = encoded;
    assert!(matches!(
        VerifiedCompactProgram::new(product, &Default::default()),
        Err(VerifyError::InvalidProduct(_))
    ));
}

#[test]
fn enum_layouts_and_constructor_operands_are_validated_before_execution() {
    let source = "enum Event { Data(i32), Unused(i32) } fn main() -> Event { Event::Data(7) }";
    let mut public = common::compact_ok(&format!("pub {source}"));
    let kagari_exec::exec_types::PublicItem::Type(ty) =
        &mut public.modules[public.root.index()].contract.public_items[0]
    else {
        panic!("enum ABI")
    };
    ty.variants[0].payload.clear();
    assert!(matches!(
        VerifiedCompactProgram::new(public, &Default::default()),
        Err(VerifyError::InvalidProduct(_))
    ));
    let mut module = raw(&format!("pub {source}"));
    let enumeration = module
        .enumerations
        .iter()
        .position(|layout| *layout.declaration.module() == module.identity)
        .unwrap();
    common::edit_definition(
        &mut module.enumerations[enumeration].variants[0].declaration,
        |_, segments| segments[0].name = "Other",
    );
    assert_eq!(reject(module), Error::InvalidEnumLayout);
    let mut module = raw(&format!("pub {source}"));
    let mut absent = module.enumerations[enumeration].declaration.clone();
    common::edit_definition(&mut absent, |_, segments| segments[0].name = "Absent");
    module.enumerations[enumeration].variants[0].payload[0] =
        Ty::enumeration(kagari_types::ty::NominalTy {
            associated_types: Default::default(),
            declaration: absent.clone(),
            arguments: Vec::new(),
        });
    assert_eq!(reject(module), Error::InvalidEnumLayout);
    let mut module = raw(&format!("pub {source}"));
    for instruction in module
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::MakeEnum { variant, .. } = instruction {
            *variant = 99;
        }
    }
    assert_eq!(reject(module), Error::InvalidEnumInitializer);
    let cancel = Default::default();
    let good = common::source_free_compact(&common::mir_ok(source), &cancel);
    let id = FunctionRef::new(
        good.program()
            .functions
            .iter()
            .position(|function| function.identity.declaration.name() == Some("main"))
            .unwrap(),
    );
    let site = good
        .instructions(id)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::MakeEnum)
        .unwrap();
    let Operands::Construct {
        ref_base,
        scalar_base,
        dst,
        layout,
        variant,
    } = site.operands
    else {
        unreachable!()
    };
    for operands in [
        Operands::Construct {
            ref_base,
            scalar_base,
            dst,
            layout: 99,
            variant,
        },
        Operands::Construct {
            ref_base,
            scalar_base,
            dst,
            layout,
            variant: Some(99),
        },
        Operands::Construct {
            ref_base,
            scalar_base: 0,
            dst,
            layout,
            variant,
        },
    ] {
        let mut forged = good.program().clone();
        let code = encode(site.opcode, operands).unwrap();
        forged.functions[id.index()].words[site.start_pc..site.next_pc]
            .copy_from_slice(code.as_words());
        assert!(matches!(
            VerifiedCompactProgram::new(forged, &cancel),
            Err(VerifyError::InvalidProduct(_))
        ));
    }
}

#[test]
fn conflicting_native_contracts_cannot_be_hidden_by_import_interning() {
    let checked = common::mir_ok_with_io(include_str!(
        "../../tests/fixtures/native-print-contract-conflict.kgr"
    ));
    let mut program = checked.into_unverified();
    let root = program
        .modules
        .iter_mut()
        .find(|module| module.identity == program.root)
        .unwrap();
    let marker = &root
        .abi
        .trait_contracts
        .iter()
        .find(|contract| contract.abi.name == "Marker")
        .expect("declared marker trait")
        .declaration
        .clone();
    let mut calls = root
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
        .filter_map(|instruction| match instruction {
            Instruction::Call {
                callee: CallTarget::Native(import),
                ..
            } => Some(import),
            _ => None,
        });
    calls.next().unwrap();
    // The per-call application cannot replace its defining provider's signature.
    calls.next().unwrap().requirements.push(GenericBound {
        ty: Ty::builtin(BuiltinType::I32),
        constraints: vec![NominalTy {
            declaration: marker.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        }],
    });
    // The added bound has a real declaration and an implementation for i32;
    // its local shape is valid, but the provider never declared this requirement.
    common::verify_edited(root.clone()).unwrap();
    assert!(matches!(
        verify_mir_program(program, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::InvalidGraph,
    ));
}

fn reject(module: MirModule) -> Error {
    common::verify_edited(module).unwrap_err().kind
}

fn concrete_delivery(layout: &EnumLayout) -> bool {
    layout.declaration.name() == Some("Delivery") && layout.arguments.iter().all(Ty::is_concrete)
}

fn check_unread_delivery_arguments(
    mir: &MirProgram,
    compact: &CompactProgram,
    cancel: &CancellationToken,
) {
    let extra_application = |edit: fn(&mut EnumLayout)| {
        let mut forged = mir.clone();
        let root = forged
            .modules
            .iter_mut()
            .find(|module| module.identity == forged.root)
            .unwrap();
        let mut extra = root
            .enumerations
            .iter()
            .find(|layout| concrete_delivery(layout))
            .unwrap()
            .clone();
        let declaration = extra.declaration.clone();
        edit(&mut extra);
        root.enumerations.push(extra.clone());
        common::verify_edited(root.clone()).unwrap();
        let mut forged_compact = compact.clone();
        forged_compact.modules[forged_compact.root.index()]
            .enumerations
            .push(extra);
        (
            declaration,
            verify_mir_program(forged, cancel)
                .err()
                .map(|error| error.kind),
            VerifiedCompactProgram::new(forged_compact, cancel).err(),
        )
    };
    // bool has the same Family::Item as Tag. Its missing Marker bound
    // must invalidate an unused application even though its payload fits.
    let (id, mir_error, compact_error) = extra_application(|extra| {
        extra.arguments[0] = Ty::builtin(BuiltinType::Bool);
    });
    assert!(matches!(mir_error, Some(ProgramErrorKind::EnumContract(found)) if found == id));
    assert_eq!(
        compact_error,
        Some(VerifyError::InvalidProduct("layout application bounds"))
    );

    // Source is a phantom argument. A missing cursor cannot hide in it.
    let (_, mir_error, compact_error) = extra_application(|extra| {
        let TyKind::Trait(mut view) = extra.arguments[1].clone().into_kind() else {
            panic!("expected an applied iterable");
        };
        view.associated_types
            .retain(|key, _| key.name() != Some("Iter"));
        extra.arguments[1] = Ty::interface(view);
    });
    assert!(
        matches!(mir_error, Some(ProgramErrorKind::InvalidGraph)),
        "unexpected linked errors {mir_error:?} / {compact_error:?}"
    );
    assert_eq!(
        compact_error,
        Some(VerifyError::InvalidProduct("linked type proofs"))
    );
}

#[test]
fn linked_layouts_prove_unread_projected_fields_and_payloads() {
    let source = include_str!("../../tests/fixtures/projected-layout.kgr");
    let cancel = CancellationToken::default();
    let mir = common::mir_ok(source);
    let mut compact = common::source_free_compact(&mir, &cancel)
        .into_parts()
        .program;
    let mut mir = mir.into_unverified();
    check_unread_delivery_arguments(&mir, &compact, &cancel);

    let forge_payload = |layouts: &mut [EnumLayout]| {
        let layout = layouts
            .iter_mut()
            .find(|layout| concrete_delivery(layout))
            .unwrap();
        let payload = &mut layout.variants[0].payload;
        assert_eq!(payload, &[Ty::builtin(BuiltinType::I32)]);
        payload[0] = Ty::builtin(BuiltinType::Bool);
        layout.declaration.clone()
    };
    let mut forged = mir.clone();
    let root = forged
        .modules
        .iter_mut()
        .find(|module| module.identity == forged.root)
        .unwrap();
    let declaration = forge_payload(&mut root.enumerations);
    common::verify_edited(root.clone()).unwrap();
    assert!(matches!(
        verify_mir_program(forged, &cancel).unwrap_err().kind,
        ProgramErrorKind::EnumContract(id) if id == declaration
    ));
    let mut forged = compact.clone();
    let root = &mut forged.modules[forged.root.index()];
    forge_payload(&mut root.enumerations);
    assert!(
        local_enum_abi_matches(
            &root.enumerations,
            &root.identity,
            &root.contract.public_items,
            &cancel
        )
        .unwrap()
    );
    assert!(matches!(
        VerifiedCompactProgram::new(forged, &cancel),
        Err(VerifyError::InvalidProduct("enum layout ABI"))
    ));

    let forge = |layouts: &mut [StructLayout]| {
        let layout = layouts
            .iter_mut()
            .find(|layout| layout.name() == Some("Envelope"))
            .unwrap();
        let callback = |parameter| {
            Ty::new(TyKind::Function {
                params: vec![Ty::builtin(parameter)],
                result: Box::new(Ty::builtin(BuiltinType::Bool)),
            })
        };
        assert_eq!(layout.fields[0].ty, callback(BuiltinType::I32));
        layout.fields[0].ty = callback(BuiltinType::Bool);
        layout.declaration.clone()
    };
    let root = mir
        .modules
        .iter_mut()
        .find(|module| module.identity == mir.root)
        .unwrap();
    // Outside the projected parameter, the callback result is already fixed.
    let mut malformed = root.clone();
    local_struct(&mut malformed, "Envelope").fields[0].ty = Ty::new(TyKind::Function {
        params: vec![Ty::builtin(BuiltinType::I32)],
        result: Box::new(Ty::builtin(BuiltinType::I32)),
    });
    assert_eq!(reject(malformed), Error::InvalidStructLayout);
    let declaration = forge(&mut root.structures);
    // A single module cannot resolve a generic projection against the linked impls.
    common::verify_edited(root.clone()).unwrap();
    assert!(matches!(
        verify_mir_program(mir, &cancel).unwrap_err().kind,
        ProgramErrorKind::StructContract(id) if id == declaration
    ));
    forge(&mut compact.modules[compact.root.index()].structures);
    assert!(matches!(
        VerifiedCompactProgram::new(compact, &cancel),
        Err(VerifyError::InvalidProduct("structure layout ABI"))
    ));
}

#[test]
fn layouts_reject_duplicate_owners_and_foreign_declarations() {
    let source = "pub struct P { var value: i32 } fn main() -> i32 { P { value: 42 }.value }";
    let original = raw(source);
    let mut module = original.clone();
    let duplicate = local_struct(&mut module, "P").clone();
    module.structures.push(duplicate);
    assert_eq!(reject(module), Error::InvalidStructLayout);
    let mut module = original.clone();
    common::edit_definition(
        &mut local_struct(&mut module, "P").fields[0].declaration,
        |module, _| *module = module.child("other").unwrap(),
    );
    assert_eq!(reject(module), Error::InvalidStructLayout);
    let mut module = original;
    let layout = local_struct(&mut module, "P");
    layout.fields.push(layout.fields[0].clone());
    assert_eq!(reject(module), Error::InvalidStructLayout);
}

#[test]
fn struct_initializers_require_every_slot_once_and_the_declared_representation() {
    let source = "struct P { var number: i32, val flag: bool } fn main() -> P { P { flag: true, number: 42 } }";
    for invalid in [0, 1, 2] {
        let mut module = raw(source);
        for instruction in module
            .functions
            .iter_mut()
            .flat_map(|f| &mut f.blocks)
            .flat_map(|b| &mut b.instructions)
        {
            if let Instruction::MakeStruct { fields, .. } = instruction {
                match invalid {
                    0 => {
                        fields.pop();
                    }
                    1 => fields[1].slot = fields[0].slot,
                    _ => fields[1].slot = usize::MAX,
                }
            }
        }
        assert_eq!(reject(module), Error::InvalidStructInitializer);
    }
    let mut module = raw(source);
    for instruction in module
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::MakeStruct { fields, .. } = instruction {
            for field in fields {
                field.slot = 1 - field.slot;
            }
        }
    }
    assert!(matches!(
        reject(module),
        Error::Contract(ContractError::TypeMismatch {
            context: "struct field initializer",
            ..
        })
    ));
}

#[test]
fn field_operands_require_an_existing_owner_slot_type_and_write_permission() {
    let source = "struct P { var number: i32, val flag: bool } fn main() -> i32 { val p = P { number: 1, flag: true }; p.number = 42; p.number }";
    let mut module = raw(source);
    let layout = local_struct(&mut module, "P");
    layout.fields[0].mutable = false;
    let declaration = layout.declaration.clone();
    let private = module
        .abi
        .private_types
        .iter_mut()
        .find(|ty| ty.declaration == declaration)
        .unwrap();
    private.definition.fields[0].mutable = false;
    assert_eq!(reject(module), Error::ReadOnlyField);
    let mut module = raw(source);
    for instruction in module
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::ReadAggregateField { field, .. } = instruction {
            field.slot = 999;
        }
    }
    assert_eq!(reject(module), Error::InvalidField);
    let mut module = raw(source);
    for instruction in module
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::ReadAggregateField { field, .. } = instruction {
            common::edit_definition(&mut field.owner.declaration, |module, _| {
                *module = module.child("different").unwrap()
            });
        }
    }
    assert_eq!(reject(module), Error::InvalidField);
    let mut module = raw(source);
    for instruction in module
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::ReadAggregateField { field, .. } = instruction {
            field.slot = 1;
        }
    }
    assert!(matches!(
        reject(module),
        Error::Contract(ContractError::TypeMismatch {
            context: "field read",
            ..
        })
    ));
}

#[test]
fn rejects_missing_call_and_duplicate_instance_identity_before_bytecode() {
    let mut module = raw("fn f(x: i32) -> i32 { x } fn main() -> i32 { f(7) }");
    for instruction in &mut module.functions[1].blocks[0].instructions {
        if let Instruction::Call { callee, .. } = instruction {
            *callee = CallTarget::Function(InstanceId::new(999));
        }
    }
    assert_eq!(reject(module), Error::InvalidCall(InstanceId::new(999)));
    let mut module = raw("fn a() {} fn b() {}");
    module.functions[1].instance = module.functions[0].instance.clone();
    assert_eq!(reject(module), Error::InvalidInstance);
    let mut module = raw("fn a() {} fn b() {}");
    module.functions[1].id = module.functions[0].id;
    assert_eq!(reject(module), Error::InvalidInstance);
}

#[test]
fn checks_call_arity_and_return_contracts() {
    let mut module = raw("fn f(x: i32) -> i32 { x } fn main() -> i32 { f(7) }");
    for instruction in &mut module.functions[1].blocks[0].instructions {
        if let Instruction::Call { args, .. } = instruction {
            args.clear();
        }
    }
    assert_eq!(
        reject(module),
        Error::CallArity {
            expected: 1,
            found: 0
        }
    );
    let mut module = raw("fn main() -> i32 { 7 }");
    module.functions[0].blocks[0].terminator = Some(Terminator::Return(None));
    assert!(matches!(
        reject(module),
        Error::Contract(ContractError::TypeMismatch {
            context: "return value",
            ..
        })
    ));
}

#[test]
fn checks_block_termination_targets_and_debug_alignment() {
    let mut module = raw("fn main() {}");
    module.functions[0].blocks[0].terminator = None;
    assert_eq!(reject(module), Error::MissingTerminator);
    let mut module = raw("fn main() {}");
    module.functions[0].blocks[0].terminator = Some(Terminator::Jump(BlockId::new(9)));
    assert_eq!(reject(module), Error::InvalidBlock(BlockId::new(9)));
    let mut module = raw("fn main() {}");
    module.functions[0].blocks[0].instruction_spans.clear();
    assert_eq!(reject(module), Error::InvalidDebugMetadata);
    let mut module = raw("fn main() -> i32 { val value = 1; value }");
    module.functions[0].blocks[0].instruction_scopes.clear();
    assert_eq!(reject(module), Error::InvalidDebugMetadata);
    let mut module = raw("fn main() -> i32 { val value = 1; value }");
    module.functions[0].debug.lexical_scopes[1].parent = Some(99);
    assert_eq!(reject(module), Error::InvalidDebugMetadata);
}

#[test]
fn temporary_annotations_cannot_forge_their_storage_type() {
    let mut module = raw("fn main() -> i32 { 7 }");
    if let Instruction::LoadConst { dst, .. } = &mut module.functions[0].blocks[0].instructions[0] {
        dst.ty = ValueType::Bool;
    }
    let error = common::verify_edited(module).unwrap_err();
    assert_eq!(error.instruction, Some(0));
    assert!(error.span.is_some());
    assert!(matches!(
        error.kind,
        Error::Contract(ContractError::TypeMismatch {
            context: "temporary annotation",
            ..
        })
    ));
}

#[test]
fn requires_initialization_on_every_predecessor() {
    let source = "fn choose(flag: bool) -> i32 { if flag { 1 } else { 2 } }";
    let mut module = raw(source);
    common::verify_edited(module.clone()).unwrap();
    let function = &mut module.functions[0];
    let Some(Terminator::Branch {
        then_block,
        else_block,
        ..
    }) = function.blocks[function.entry.index()].terminator
    else {
        panic!("expected a branch in the entry block");
    };
    // The else value has the right type for the join, but is not defined on the then path.
    let else_value = function.blocks[else_block.index()].edge_arguments[0][0];
    function.blocks[then_block.index()].edge_arguments[0][0] = else_value;
    let error = common::verify_edited(module).unwrap_err();
    assert_eq!(error.block, Some(then_block));
    assert_eq!(error.kind, Error::UninitializedTemp(else_value.temp));

    let mut module = raw("fn main() -> i32 { val x = 7; x }");
    let block = &mut module.functions[0].blocks[0];
    let index = block
        .instructions
        .iter()
        .position(|i| matches!(i, Instruction::StoreLocal { .. }))
        .unwrap();
    block.instructions.remove(index);
    block.instruction_spans.remove(index);
    block.instruction_scopes.remove(index);
    assert_eq!(reject(module), Error::UninitializedLocal(LocalId::new(0)));
}

#[test]
fn a_loop_backedge_does_not_initialize_the_first_iteration() {
    let mut module = raw("fn main() -> i32 { var n = 0; while n < 3 { n += 1; } n }");
    let entry = &mut module.functions[0].blocks[0];
    let index = entry
        .instructions
        .iter()
        .position(|i| matches!(i, Instruction::StoreLocal { .. }))
        .unwrap();
    entry.instructions.remove(index);
    entry.instruction_spans.remove(index);
    entry.instruction_scopes.remove(index);
    assert_eq!(reject(module), Error::UninitializedLocal(LocalId::new(0)));
}

#[test]
fn rejects_use_before_definition_within_a_block() {
    let mut module = raw("fn main() -> i32 { 7 }");
    module.functions[0].blocks[0].instructions[0] = Instruction::Move {
        dst: MirValue {
            temp: TempId::new(0),
            ty: ValueType::I32,
        },
        src: MirValue {
            temp: TempId::new(0),
            ty: ValueType::I32,
        },
    };
    assert_eq!(reject(module), Error::UninitializedTemp(TempId::new(0)));
}

#[test]
fn validates_effects_parameter_layout_and_encoding_limits() {
    let mut module = raw("fn main() -> i32 { 1 + 2 }");
    module.functions[0].effects = EffectSet::default();
    assert_eq!(reject(module), Error::MissingEffects);
    let mut module = raw("fn f(x: i32, y: i32) -> i32 { x }");
    module.functions[0].params[0].local = LocalId::new(1);
    assert_eq!(reject(module), Error::InvalidParameterLayout);
    let mut module = raw("fn main() {}");
    module.functions[0].temps.resize(
        usize::from(u16::MAX) + 1,
        MirTemp {
            ty: ValueType::Unit,
        },
    );
    assert_eq!(
        reject(module),
        Error::Limit {
            resource: "temporaries",
            limit: u16::MAX as usize
        }
    );
}

#[test]
fn mir_checks_numeric_operation_contracts() {
    let mut module = raw("fn main() -> bool { true == false }");
    for instruction in &mut module.functions[0].blocks[0].instructions {
        if let Instruction::Binary { op, .. } = instruction {
            *op = BinaryOp::Add;
        }
    }
    assert!(matches!(
        reject(module),
        Error::Contract(ContractError::InvalidOperation { .. })
    ));
}

#[test]
fn native_contracts_apply_before_bytecode_emission() {
    let mut module = raw("fn main(value: String) -> bool { value.contains(\"x\") }");
    let args = module.functions[0]
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.instructions)
        .find_map(|instruction| match instruction {
            Instruction::Call {
                callee: CallTarget::Native(import),
                args,
                ..
            } if import.instance.declaration.name() == Some("contains") => Some(args),
            _ => None,
        })
        .expect("checked String::contains call");
    assert_eq!(args.len(), 2);
    args.pop();
    assert!(matches!(
        reject(module),
        Error::Contract(ContractError::InvalidOperation {
            reason: "native call arity mismatch",
        })
    ));
}

#[test]
fn verification_bounds_the_flow_matrix_before_allocating_it() {
    let mut module = raw("fn main() {}");
    let function = &mut module.functions[0];
    function.temps.resize(
        u16::MAX as usize,
        MirTemp {
            ty: ValueType::Unit,
        },
    );
    let entry = &function.blocks[function.entry.index()];
    let block = BasicBlock {
        parameters: Vec::new(),
        edge_arguments: Default::default(),
        instructions: Vec::new(),
        instruction_spans: Vec::new(),
        instruction_scopes: Vec::new(),
        terminator: Some(Terminator::Return(None)),
        terminator_span: entry.terminator_span,
        terminator_scope: entry.terminator_scope,
    };
    function.blocks.resize(8193, block);
    assert_eq!(
        reject(module),
        Error::Limit {
            resource: "definite-initialization state bytes",
            limit: 64 * 1024 * 1024
        }
    );
}

#[test]
fn verification_observes_cancellation_even_for_empty_modules() {
    let module = raw("");
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        verify_mir(module, &cancel).unwrap_err().kind,
        Error::Cancelled
    );
}

#[test]
fn unused_public_aggregate_templates_reject_malformed_member_shapes() {
    for source in [
        "pub struct Box<T> { val value: T } fn main() {}",
        "pub enum Box<T> { Value(T) } fn main() {}",
    ] {
        let mut original = raw(source);
        let PublicItem::Type(template) = &original.abi.public_items[0] else {
            unreachable!()
        };
        let declaration = template.generic_params[0]
            .owner
            .authored()
            .expect("authored Box binder")
            .clone();
        assert!(
            original
                .structures
                .iter()
                .all(|layout| layout.declaration != declaration)
        );
        // A declaration-only product must validate the shape independently of layouts.
        original
            .enumerations
            .retain(|layout| layout.declaration != declaration);
        common::verify_edited(original.clone()).unwrap();
        let mut bytecode = common::compact_ok(source);
        bytecode.modules[bytecode.root.index()]
            .enumerations
            .retain(|layout| layout.declaration != declaration);
        VerifiedCompactProgram::new(bytecode.clone(), &Default::default()).unwrap();
        for mutation in 0..5 {
            let mut invalid = original.clone();
            let PublicItem::Type(template) = &mut invalid.abi.public_items[0] else {
                unreachable!()
            };
            match mutation {
                0 => template.name.clear(),
                1 if template.kind == TypeDefKind::Struct => template.fields[0].name.clear(),
                1 => template.variants[0].name.clear(),
                2 if template.kind == TypeDefKind::Struct => {
                    template.fields.push(template.fields[0].clone())
                }
                2 => template.variants.push(template.variants[0].clone()),
                3 if template.kind == TypeDefKind::Struct => template.variants.push(VariantDef {
                    shape: Default::default(),
                    name: "Unexpected".into(),
                    payload: vec![],
                }),
                3 => template.fields.push(FieldDef {
                    host_policy: None,
                    visibility: Visibility::Public,
                    name: "unexpected".into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    mutable: false,
                }),
                _ => {
                    let duplicate = invalid.abi.public_items[0].clone();
                    invalid.abi.public_items.push(duplicate);
                }
            }
            let mut invalid_bytecode = bytecode.clone();
            invalid_bytecode.modules[invalid_bytecode.root.index()]
                .contract
                .public_items = invalid.abi.public_items.clone();
            assert_eq!(
                common::verify_edited(invalid).unwrap_err().kind,
                Error::InvalidPublicAbi
            );
            assert!(matches!(
                VerifiedCompactProgram::new(invalid_bytecode, &Default::default()),
                Err(VerifyError::InvalidProduct(_))
            ));
        }
    }
}

#[test]
fn public_layout_matching_observes_cancellation_including_empty_inputs() {
    let mut source = String::new();
    for index in 0..128 {
        source.push_str(&format!(
            "pub struct S{index}<T> {{ val value: T }} pub enum E{index}<T> {{ Data(T) }} "
        ));
    }
    source.push_str("fn main() { val s = S127 { value: 42 }; val e = E127::Data(true); }");
    let module = raw(&source);
    let cancel = CancellationToken::default();
    assert_eq!(
        local_struct_abi_matches(
            &module.structures,
            &module.identity,
            &module.abi.public_items,
            &cancel,
        ),
        Ok(true)
    );
    assert_eq!(
        local_enum_abi_matches(
            &module.enumerations,
            &module.identity,
            &module.abi.public_items,
            &cancel,
        ),
        Ok(true)
    );
    cancel.cancel();
    for empty in [false, true] {
        let items = if empty {
            &[][..]
        } else {
            &module.abi.public_items[..]
        };
        assert_eq!(
            local_struct_abi_matches(
                if empty { &[] } else { &module.structures },
                &module.identity,
                items,
                &cancel,
            ),
            Err(kagari_base::cancellation::Cancelled)
        );
        assert_eq!(
            local_enum_abi_matches(
                if empty { &[] } else { &module.enumerations },
                &module.identity,
                items,
                &cancel,
            ),
            Err(kagari_base::cancellation::Cancelled)
        );
    }
    assert_eq!(
        verify_mir(module, &cancel).unwrap_err().kind,
        Error::Cancelled
    );
}
