mod access;
mod async_cases;
mod numeric_cases;
mod park_cases;
mod tail_cases;
mod value_products;

use super::{
    Budget, Site, VerifiedCompactProgram, VerifyError,
    operands::Slot,
    origins::Diagnostics as DiagnosticAdmission,
    product::Product,
    structure::{VerifiedBody, verify_function},
};
use crate::{
    catalog,
    edit::rewrite,
    program::{
        CompactFunction, CompactModule, CompactProgram, ConstantOperand, DebugLocal, FuncDebugInfo,
        ModuleRef, Origin, PcOrigin, SwitchCase, SwitchTable, TypedConstant,
        contract::{BodyRole, HostField, Key, Layout, ServiceRole, Shape},
        sections::{Diagnostics, Document},
    },
    wire,
    word::{AggregateMember, CompactOp, DecodedInstruction, Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::ConcreteFunctionIdentity,
    layout::{EnumLayout, EnumVariantLayout, StructLayout},
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    variant::VariantShape,
    visibility::Visibility,
};
use std::{assert_matches, sync::Arc};

fn fixture(params: &[BuiltinType], locals: &[BuiltinType], result: BuiltinType) -> CompactProgram {
    let identity = ModuleIdentity::single_file("fixture");
    let definition = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "entry", 0)
        .unwrap();
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![CompactModule {
            realization_of: None,
            identity,
            dependencies: vec![],
            layouts: vec![],
            interfaces: vec![],
            exports: vec![],
            structures: vec![],
            enumerations: vec![],
            constants: vec![],
            statics: vec![],
            vtables: vec![],
            native_imports: vec![],
            host_fields: vec![],
        }],
        functions: vec![CompactFunction {
            identity: ConcreteFunctionIdentity {
                declaration: definition,
                arguments: vec![],
                generated: None,
            },
            signature: Signature {
                params: params.iter().copied().map(Ty::builtin).collect(),
                result: Ty::builtin(result),
            },
            refs: vec![],
            scalars: params
                .iter()
                .chain(locals)
                .map(|&ty| SlotType::Value(Ty::builtin(ty)))
                .collect(),
            max_out_refs: 0,
            max_out_scalars: 0,
            role: BodyRole::Ordinary,
            access: Visibility::Private,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: FuncDebugInfo::default(),
        }],
        entry: None,
        reflection: None,
        source_manifest: None,
        reload: None,
    }
}

fn emit(body: &mut CompactFunction, opcode: Opcode, operands: Operands) -> u32 {
    let pc = body.words.len() as u32;
    body.words
        .extend_from_slice(encode(opcode, operands).unwrap().as_words());
    pc
}

fn with_origin(body: &mut CompactFunction, opcode: Opcode, operands: Operands) -> u32 {
    let pc = emit(body, opcode, operands);
    body.debug.origins.push(PcOrigin {
        pc,
        origin: Origin::Synthetic,
    });
    pc
}

fn check(program: &CompactProgram) -> Result<Vec<DecodedInstruction>, VerifyError> {
    check_body(program, 0).map(|body| body.decoded)
}

fn check_body(program: &CompactProgram, index: usize) -> Result<VerifiedBody, VerifyError> {
    let cancel = CancellationToken::default();
    let mut draft = program.clone();
    async_cases::install_futures(&mut draft);
    let program = &draft;
    let mut budget = Budget::for_body(&program.functions[index], &cancel);
    let closures = super::closures::collect(program, None, &cancel)?;
    let catalog = catalog::verify_product(program, None, &cancel)?;
    let product = Product::new(catalog.graph, &closures, &catalog.vtables);
    let mut diagnostics = DiagnosticAdmission::from_program(program, &cancel)?;
    verify_function(&product, index, None, &mut diagnostics, &mut budget)
}

#[test]
fn empty_construction_consumes_staged_inputs_and_enum_tag_has_exact_type() {
    let mut program = fixture(&[BuiltinType::I32], &[BuiltinType::U32], BuiltinType::U32);
    let mut provider = program.modules[0].clone();
    provider.identity =
        ModuleIdentity::new(provider.identity.package().as_str(), ["enums"]).unwrap();
    let declaration = DefinitionId::root(provider.identity.clone())
        .unwrap()
        .child(DefinitionKind::Enum, "Either", 0)
        .unwrap();
    let layout = EnumLayout {
        declaration: declaration.clone(),
        arguments: vec![],
        variants: vec![
            EnumVariantLayout {
                shape: VariantShape::Positional,
                declaration: declaration
                    .child(DefinitionKind::Variant, "Empty", 0)
                    .unwrap(),
                payload: vec![],
            },
            EnumVariantLayout {
                shape: VariantShape::Positional,
                declaration: declaration
                    .child(DefinitionKind::Variant, "Item", 0)
                    .unwrap(),
                payload: vec![Ty::builtin(BuiltinType::I32)],
            },
        ],
    };
    let application = layout.application();
    provider.enumerations.push(application.clone());
    provider.layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Enumeration {
            layout,
            units: vec![true, false],
        },
    });
    program.modules[0].enumerations.push(application);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(provider);
    let body = &mut program.functions[0];
    body.refs.push(SlotType::Value(Ty::enumeration(NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    })));
    body.max_out_scalars = 1;
    let stage = Operands::Ab { a: 2, b: 0 };
    emit(body, Opcode::MoveToOutScalar, stage);
    with_origin(
        body,
        Opcode::MakeEnum,
        Operands::Construct {
            ref_base: 0,
            scalar_base: 0,
            dst: 0,
            layout: 0,
            variant: Some(0),
        },
    );
    let rest = body.clone();
    let append = |body: &mut CompactFunction| {
        with_origin(
            body,
            Opcode::MakeEnum,
            Operands::Construct {
                ref_base: 0,
                scalar_base: 2,
                dst: 0,
                layout: 0,
                variant: Some(1),
            },
        );
        with_origin(
            body,
            Opcode::EnumTag,
            Operands::AggregateRead {
                receiver: 0,
                dst: 1,
                layout: 0,
                member: AggregateMember::Tag,
            },
        );
        with_origin(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    };
    append(body);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped aggregate input",
            ..
        })
    );

    let body = &mut program.functions[0];
    *body = rest;
    emit(body, Opcode::MoveToOutScalar, stage);
    append(body);
    assert!(check(&program).is_ok());

    let cancel = CancellationToken::default();
    let bytes = wire::encode(&program, &cancel).unwrap();
    for raw in [program.clone(), wire::decode(&bytes, &cancel).unwrap()] {
        let root = raw.root;
        let provider = raw.modules[root.index()].dependencies[0];
        assert!(raw.modules[root.index()].layouts.is_empty());
        let verified = VerifiedCompactProgram::new(raw, &cancel).unwrap();
        assert!(Arc::ptr_eq(
            &verified.layout(root).enums[0].variants,
            &verified.layout(provider).enums[0].variants,
        ));
    }

    let body = &mut program.functions[0];
    body.scalars[1] = SlotType::Value(Ty::builtin(BuiltinType::I32));
    body.signature.result = Ty::builtin(BuiltinType::I32);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
}

#[test]
fn expanded_layout_keys_are_bounded_before_comparing_duplicate_definitions() {
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    emit(
        &mut program.functions[0],
        Opcode::ReturnUnit,
        Operands::None,
    );
    let module = &mut program.modules[0];
    let declaration = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Struct, "Expanded", 0)
        .unwrap();
    for _ in 0..2 {
        let mut ty = Ty::builtin(BuiltinType::I32);
        for _ in 0..12 {
            ty = Ty::tuple(vec![ty.clone(), ty]);
        }
        module.layouts.push(Layout {
            access: Visibility::Public,
            shape: Shape::Structure(StructLayout {
                is_value: false,
                declaration: declaration.clone(),
                arguments: vec![ty],
                fields: vec![],
            }),
        });
    }
    assert_eq!(
        VerifiedCompactProgram::new(program, &CancellationToken::default()).unwrap_err(),
        VerifyError::Limit("expanded type"),
    );
}

#[test]
fn a_local_initialized_on_only_one_branch_is_not_readable_at_the_join() {
    let mut program = fixture(&[BuiltinType::Bool], &[BuiltinType::I32], BuiltinType::I32);
    let body = &mut program.functions[0];
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 7 });
    let ret = with_origin(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    body.debug.locals.push(DebugLocal {
        name: "joined".into(),
        bank: SlotBank::Scalar,
        slot: 1,
        pcs: ret..ret + 1,
    });
    // Optional checks cannot mask an invalid executable read at that point.
    assert_matches!(
        VerifiedCompactProgram::new(program.clone(), &CancellationToken::default()),
        Err(VerifyError::InvalidProduct {
            reason: "read of uninitialized local",
            ..
        })
    );

    // Replace the explicit read with a watch on the same join.
    let body = &mut program.functions[0];
    body.signature.result = Ty::builtin(BuiltinType::Unit);
    body.words[ret as usize] = encode(Opcode::ReturnUnit, Operands::None)
        .unwrap()
        .as_words()[0];
    let admitted =
        VerifiedCompactProgram::new(program.clone(), &CancellationToken::default()).unwrap();
    assert!(admitted.program().functions[0].debug.locals.is_empty());
    assert_eq!(
        admitted.program().functions[0].debug.origins,
        program.functions[0].debug.origins
    );
    // With both edges reaching the load, the watch is definitely assigned.
    program.functions[0].words[0] = encode(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 1,
        },
    )
    .unwrap()
    .as_words()[0];
    assert!(check(&program).is_ok());
}

fn call_fixture() -> CompactProgram {
    let mut program = fixture(
        &[BuiltinType::I32, BuiltinType::I64],
        &[],
        BuiltinType::Unit,
    );
    program.functions[0].max_out_scalars = 2;
    let mut callee = program.functions[0].clone();
    callee.identity.declaration = callee
        .identity
        .declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Function, "callee", 0)
        .unwrap();
    callee.signature.params.truncate(1);
    callee.scalars.truncate(1);
    callee.max_out_scalars = 0;
    with_origin(&mut callee, Opcode::ReturnUnit, Operands::None);
    program.functions.push(callee);
    program
}

fn call(body: &mut CompactFunction, ref_base: u32) {
    with_origin(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base,
            scalar_base: 2,
            result: ResultSlot::Unit,
            target: 1,
        },
    );
}

#[test]
fn never_direct_call_requires_no_destination_and_a_trap_continuation() {
    let mut program = call_fixture();
    let never = Ty::builtin(BuiltinType::Never);
    let callee = &mut program.functions[1];
    callee.signature.result = never.clone();
    let word = |opcode| encode(opcode, Operands::None).unwrap().as_words()[0];
    callee.words[0] = word(Opcode::Trap);
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    let call_pc = body.words.len();
    call(body, 0);
    let trap_pc = with_origin(body, Opcode::Trap, Operands::None) as usize;
    check(&program).unwrap();
    let caller = &mut program.functions[0];
    emit(caller, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(caller, 0);
    with_origin(caller, Opcode::ReturnUnit, Operands::None);
    check_body(&program, 1).unwrap();

    let mut returns = program.clone();
    returns.functions[1].words[0] = word(Opcode::ReturnUnit);
    assert_matches!(
        check_body(&returns, 1).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "return does not match signature",
            ..
        }
    );

    let mut falls_through = program.clone();
    falls_through.functions[0].words[trap_pc] = word(Opcode::ReturnUnit);
    assert_matches!(
        check(&falls_through).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "Never operation lacks its trap continuation",
            ..
        }
    );

    let forged = encode(
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 2,
            result: ResultSlot::Scalar(0),
            target: 1,
        },
    )
    .unwrap();
    program.functions[0].words[call_pc..trap_pc].copy_from_slice(forged.as_words());
    assert_matches!(
        check(&program).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "Never operation has a destination",
            ..
        }
    );
}

#[test]
fn impossible_formal_requires_a_trap_entry_and_cannot_be_supplied_by_a_window() {
    let mut program = call_fixture();
    let never = Ty::builtin(BuiltinType::Never);
    let callee = &mut program.functions[1];
    callee.signature.params[0] = never;
    callee.scalars.clear();
    callee.words.clear();
    callee.debug.origins.clear();
    with_origin(callee, Opcode::Trap, Operands::None);
    let caller = &mut program.functions[0];
    emit(caller, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(caller, 0);
    with_origin(caller, Opcode::ReturnUnit, Operands::None);
    check_body(&program, 1).unwrap();

    let mut returns = program.clone();
    returns.functions[1].words[0] = encode(Opcode::ReturnUnit, Operands::None)
        .unwrap()
        .as_words()[0];
    assert_matches!(
        check_body(&returns, 1).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "uninhabited entry must trap without a body",
            ..
        }
    );

    assert_matches!(
        check(&program).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "uninhabited outgoing window input",
            ..
        }
    );
}

#[test]
fn call_requires_the_exact_slot_and_type_and_consumes_the_window() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert!(check_body(&program, 0).unwrap().park_liveness.is_empty());

    for operands in [Operands::Ab { a: 3, b: 0 }, Operands::Ab { a: 2, b: 1 }] {
        program.functions[0].words[0] = encode(Opcode::MoveToOutScalar, operands)
            .unwrap()
            .as_words()[0];
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "uninitialized or mistyped call argument",
                ..
            })
        );
    }

    let body = &mut program.functions[0];
    body.words.clear();
    body.debug.origins.clear();
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped call argument",
            ..
        })
    );
}

#[test]
fn a_window_write_must_dominate_the_call_and_cannot_be_read_as_a_local() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    body.signature.params[1] = Ty::builtin(BuiltinType::Bool);
    body.scalars[1] = SlotType::Value(Ty::builtin(BuiltinType::Bool));
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 1,
            offset: 2,
        },
    );
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped call argument",
            ..
        })
    );

    // Both predecessors stage the required i32. A rewrite on just one
    // path must also preserve the exact type at the join.
    let mut joined = call_fixture();
    let body = &mut joined.functions[0];
    body.signature.params[1] = Ty::builtin(BuiltinType::Bool);
    body.scalars[1] = SlotType::Value(Ty::builtin(BuiltinType::Bool));
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 1,
            offset: 2,
        },
    );
    let rewrite = emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    check(&joined).unwrap();
    joined.functions[0].words[rewrite as usize] =
        encode(Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 1 })
            .unwrap()
            .as_words()[0];
    assert_matches!(
        check(&joined),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped call argument",
            ..
        })
    );

    program.functions[0].words[1] = encode(Opcode::MoveScalar, Operands::Ab { a: 0, b: 2 })
        .unwrap()
        .as_words()[0];
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local register index",
            ..
        })
    );
}

#[test]
fn a_back_edge_can_invalidate_a_previous_window_proof() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::JumpBack, Operands::Jump { offset: -2 });
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped call argument",
            ..
        })
    );

    let back_edge = &mut program.functions[0].words[3];
    *back_edge = encode(Opcode::JumpBack, Operands::Jump { offset: -3 })
        .unwrap()
        .as_words()[0];
    assert!(check(&program).is_ok());
}

#[test]
fn an_unused_call_base_rejects_even_a_high_byte_with_zero_low_byte() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 256);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "nonzero unused call base",
            ..
        })
    );
}

#[test]
fn a_branch_cannot_target_a_wide_primary_or_an_extension_word() {
    for (opcode, operands) in [
        (Opcode::LoadImmI, Operands::Imm { dst: 256, imm: 0 }),
        (Opcode::JumpLong, Operands::Jump { offset: 2 }),
    ] {
        let mut program = fixture(&[], &[BuiltinType::I32; 257], BuiltinType::Unit);
        let body = &mut program.functions[0];
        // The second word of a two-word instruction starts a new bitmap block.
        for _ in 0..30 {
            emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 0 });
        }
        emit(body, Opcode::Jump, Operands::Jump { offset: 2 });
        assert_eq!(emit(body, opcode, operands), 31);
        assert_eq!(with_origin(body, Opcode::ReturnUnit, Operands::None), 33);
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "branch target is not an instruction start",
                ..
            })
        );

        program.functions[0].words[30] = encode(Opcode::Jump, Operands::Jump { offset: 1 })
            .unwrap()
            .as_words()[0];
        let checked = check_body(&program, 0).unwrap();
        assert_eq!(checked.decoded[31].start_pc, 31);
        assert_eq!(checked.starts.instruction(31), Some(31));
        assert_eq!(checked.starts.instruction(32), None);
        assert_eq!(checked.starts.containing(32), Some(31));
        assert_eq!(checked.starts.word(32), Some(33));
        assert_eq!(checked.starts.instruction(34), None);
        assert_eq!(checked.starts.word(33), None);
    }
}

#[test]
fn switch_cases_use_exact_types_and_targets() {
    let mut program = fixture(&[BuiltinType::I32], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
    emit(body, Opcode::Switch, Operands::Index { reg: 0, index: 0 });
    emit(body, Opcode::JumpLong, Operands::Jump { offset: 2 });
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    body.switches.push(SwitchTable {
        default: 1,
        cases: vec![SwitchCase {
            choice: TypedConstant {
                ty: BuiltinType::I32,
                value: ConstantOperand::I32(7),
            },
            offset: 3,
        }],
    });
    // +2 lands on the wide jump at the first use and inside it at the
    // second. A table-level proof alone cannot establish V-EDGE.
    let mut shifted = program.clone();
    let other = &mut shifted.functions[0];
    other.words.insert(0, other.words[0]);
    other.debug.origins[0].pc += 1;
    other.switches[0].cases[0].offset = 2;
    assert_matches!(
        check(&shifted),
        Err(VerifyError::InvalidProduct {
            site: Site { pc: Some(1), .. },
            reason: "branch target is not an instruction start",
            ..
        })
    );
    let body = &mut program.functions[0];
    // M2 applies to the stored choices even if no Switch selects the table.
    let mut unused = body.switches[0].clone();
    unused.cases.push(unused.cases[0].clone());
    body.switches.push(unused);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "duplicate switch choice",
            ..
        })
    );
    program.functions[0].switches.pop();
    assert!(check(&program).is_ok());
    program.functions[0].switches[0].cases[0].offset = 2;
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "branch target is not an instruction start",
            ..
        })
    );
    let case = &mut program.functions[0].switches[0].cases[0];
    case.offset = 3;
    case.choice.ty = BuiltinType::I16;
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "switch choice exact type",
            ..
        })
    );

    let body = &mut program.functions[0];
    body.switches[0].cases.clear();
    assert!(check(&program).is_ok());
    let body = &mut program.functions[0];
    body.signature.params[0] = Ty::builtin(BuiltinType::F64);
    body.scalars[0] = SlotType::Value(body.signature.params[0].clone());
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "switch selector type",
            ..
        })
    );
}

#[test]
fn host_field_access_checks_immediate_receiver_and_setter_policy() {
    let mut program = fixture(&[BuiltinType::I32], &[], BuiltinType::I32);
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let host = root.child(DefinitionKind::HostType, "Entity", 0).unwrap();
    let other = root.child(DefinitionKind::HostType, "Other", 0).unwrap();
    for id in [&host, &other] {
        program.modules[0].layouts.push(Layout {
            access: Visibility::Private,
            shape: Shape::Service {
                ty: Ty::host(id.clone()),
                role: ServiceRole::Host,
                binding: Key {
                    owner: id.module().clone(),
                    symbol: id.name().unwrap().to_owned(),
                    arguments: vec![],
                },
            },
        });
    }
    program.modules[0].host_fields.push(HostField {
        owner: Ty::host(host.clone()),
        binding: "score".into(),
        ty: Ty::builtin(BuiltinType::I32),
        read: true,
        write: true,
    });
    let body = &mut program.functions[0];
    body.signature.params.push(Ty::host(host.clone()));
    body.refs.push(SlotType::Value(Ty::host(host)));
    let operands = Operands::Field {
        receiver: 0,
        value: 0,
        field: 0,
    };
    with_origin(body, Opcode::HostSetFieldScalar, operands);
    with_origin(body, Opcode::HostGetFieldScalar, operands);
    with_origin(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    let sealed = check_body(&program, 0).unwrap();
    let ops = &sealed.flow.operands.operations;
    // The receiver and value both occupy position zero in distinct banks.
    assert_eq!(
        ops[0].reads,
        [Some(Slot::Root(0)), Some(Slot::Scalar(0)), None]
    );
    assert_eq!(ops[0].write, None);
    assert_eq!(ops[1].reads, [Some(Slot::Root(0)), None, None]);
    assert_eq!(ops[1].write, Some(Slot::Scalar(0)));

    let other = Ty::host(root.child(DefinitionKind::HostType, "Other", 0).unwrap());
    let body = &mut program.functions[0];
    let param = std::mem::replace(&mut body.signature.params[1], other.clone());
    let slot = std::mem::replace(&mut body.refs[0], SlotType::Value(other));
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "host field receiver exact type",
            ..
        })
    );

    program.functions[0].signature.params[1] = param;
    program.functions[0].refs[0] = slot;
    program.modules[0].host_fields[0].write = false;
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "host field access",
            ..
        })
    );
}

#[test]
fn checked_i32_immediates_require_exact_slots() {
    let arithmetic = Operands::AluImm {
        dst: 1,
        lhs: 0,
        imm: -128,
    };
    for opcode in [Opcode::AddI32Imm, Opcode::SubI32Imm, Opcode::MulI32Imm] {
        let mut program = fixture(&[BuiltinType::I32], &[BuiltinType::I32], BuiltinType::I32);
        let body = &mut program.functions[0];
        with_origin(body, opcode, arithmetic);
        with_origin(body, Opcode::ReturnScalar, Operands::A { a: 1 });
        assert!(check_body(&program, 0).is_ok());

        program.functions[0].scalars[1] = SlotType::Value(Ty::builtin(BuiltinType::I64));
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "local operand exact type",
                ..
            })
        );
    }
}

#[test]
fn fused_branches_require_exact_scalar_types_and_initialized_loop_inputs() {
    let mut program = fixture(
        &[BuiltinType::I32, BuiltinType::I64],
        &[BuiltinType::I32],
        BuiltinType::Unit,
    );
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 });
    let loop_pc = with_origin(
        body,
        Opcode::ForLoopI32,
        Operands::ForLoop {
            index: 0,
            limit: 1,
            step: -1,
            offset: -1,
        },
    );
    body.debug.origins.push(PcOrigin {
        pc: loop_pc + 1,
        origin: Origin::Synthetic,
    });
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
    let body = &mut program.functions[0];
    let words = encode(
        Opcode::ForLoopI32,
        Operands::ForLoop {
            index: 0,
            limit: 2,
            step: -1,
            offset: -1,
        },
    )
    .unwrap();
    body.words[loop_pc as usize..loop_pc as usize + 2].copy_from_slice(words.as_words());
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "read of uninitialized local",
            ..
        })
    );
    let body = &mut program.functions[0];
    body.debug.origins.retain(|origin| origin.pc != loop_pc + 1);
    let words = encode(
        Opcode::JumpIfLtI32,
        Operands::CompareBranch {
            lhs: 0,
            rhs: 1,
            invert: false,
            offset: 2,
        },
    )
    .unwrap();
    body.words[loop_pc as usize..loop_pc as usize + 2].copy_from_slice(words.as_words());
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
}

#[test]
fn a_wide_loop_may_describe_its_taken_poll_at_the_non_executable_extension() {
    let mut program = fixture(
        &[BuiltinType::I32; 256],
        &[BuiltinType::I32],
        BuiltinType::Unit,
    );
    program.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "loop.kgr".into(),
            byte_length: 20,
            fingerprint: [0; 32],
        }],
    });
    let body = &mut program.functions[0];
    body.role = BodyRole::Captured;
    emit(body, Opcode::CaptureScalar, Operands::A { a: 0 });
    emit(body, Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 });
    let lp = with_origin(
        body,
        Opcode::ForLoopI32,
        Operands::ForLoop {
            index: 256,
            limit: 0,
            step: 1,
            offset: -1,
        },
    );
    let ext = lp + 2;
    body.debug.origins.push(PcOrigin {
        pc: ext,
        origin: Origin::Source {
            file: 0,
            span: 4..9,
        },
    });
    let ret = with_origin(body, Opcode::ReturnUnit, Operands::None);
    body.debug.locals.push(DebugLocal {
        name: "index".into(),
        bank: SlotBank::Scalar,
        slot: 256,
        pcs: lp..ret + 1,
    });
    let code = check(&program).unwrap();
    assert_eq!(code[2].for_loop_back_edge_origin_pc(), Some(ext as usize));
    assert_eq!(code[2].next_pc, ret as usize);
    assert!(code.iter().all(|op| op.start_pc != ext as usize));

    let cancel = CancellationToken::default();
    let admitted = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    assert_eq!(admitted.program().functions[0].debug.origins.len(), 3);
    // Inserting an unmapped instruction moves the loop, its poll and the
    // end of the watch. Neither the capture nor the move has a location.
    let mut edited = program.clone();
    rewrite(&mut edited.functions[0], &cancel, |op| {
        let item = (op.opcode, op.operands);
        if op.opcode == Opcode::MoveScalar {
            vec![item, item]
        } else {
            vec![item]
        }
    })
    .unwrap();
    let edited = super::VerifiedCompactProgram::new(edited, &cancel).unwrap();
    let mut expected = program.functions[0].debug.clone();
    for origin in &mut expected.origins {
        origin.pc += 1;
    }
    expected.locals[0].pcs = lp + 1..ret + 2;
    assert_eq!(edited.program().functions[0].debug, expected);
    assert_matches!(
        check(edited.program()).unwrap()[3].operands,
        Operands::ForLoop { offset: -2, .. }
    );
    let mut missing = program.clone();
    missing.functions[0].debug.origins.remove(1);
    rewrite(&mut missing.functions[0], &cancel, |op| {
        vec![(op.opcode, op.operands)]
    })
    .unwrap();
    let missing = VerifiedCompactProgram::new(missing, &cancel).unwrap();
    assert_eq!(missing.program().functions[0].debug.origins.len(), 2);
    let mut primary = program.clone();
    primary.functions[0].debug.origins[1].pc = lp + 1;
    let primary = VerifiedCompactProgram::new(primary, &cancel).unwrap();
    assert!(primary.program().functions[0].debug.origins.is_empty());

    let mut duplicate = program;
    duplicate.functions[0].debug.origins.insert(
        1,
        PcOrigin {
            pc: ext,
            origin: Origin::Synthetic,
        },
    );
    let duplicate = VerifiedCompactProgram::new(duplicate, &cancel).unwrap();
    assert!(duplicate.program().functions[0].debug.origins.is_empty());
}

#[test]
fn rewrite_crosses_the_short_branch_boundary_with_valid_targets() {
    let mut program = fixture(&[BuiltinType::Bool], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
    for (opcode, offset) in [(Opcode::JumpIfFalse, 32_767), (Opcode::JumpIfTrue, 32_766)] {
        emit(
            body,
            opcode,
            Operands::Branch {
                condition: 0,
                offset,
            },
        );
    }
    let move_word = (Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 });
    for _ in 2..32_767 {
        emit(body, move_word.0, move_word.1);
    }
    emit(body, Opcode::ReturnUnit, Operands::None);

    let cancel = CancellationToken::default();
    rewrite(body, &cancel, |op| {
        let original = (op.opcode, op.operands);
        if op.start_pc == 2 {
            vec![move_word, original]
        } else {
            vec![original]
        }
    })
    .unwrap();
    let checked = check(&program).unwrap();
    assert_eq!(checked[0].opcode, Opcode::JumpIfFalseLong);
    assert_eq!(checked[1].opcode, Opcode::JumpIfTrueLong);
    assert_eq!(checked[0].start_pc, 0);
    assert_eq!(checked[1].start_pc, 2);
    assert_matches!(checked[0].operands, Operands::Branch { offset: 32_770, .. });
    assert_matches!(checked[1].operands, Operands::Branch { offset: 32_768, .. });
    assert_eq!(checked.last().unwrap().start_pc, 32_770);
}

#[test]
fn an_origin_on_another_instruction_extension_is_not_a_back_edge_origin() {
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
    let jump = with_origin(body, Opcode::JumpBackLong, Operands::Jump { offset: 0 });
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert!(check(&program).is_ok());
    program.functions[0].debug.origins.insert(
        1,
        PcOrigin {
            pc: jump + 1,
            origin: Origin::Synthetic,
        },
    );
    let admitted = VerifiedCompactProgram::new(program, &CancellationToken::default()).unwrap();
    assert!(admitted.program().functions[0].debug.origins.is_empty());
}

#[test]
fn string_display_uses_the_builtin_carrier() {
    let mut program = fixture(&[BuiltinType::String], &[], BuiltinType::String);
    let body = &mut program.functions[0];
    body.refs.append(&mut body.scalars);
    with_origin(body, Opcode::DisplayString, Operands::Ab { a: 0, b: 0 });
    with_origin(body, Opcode::ReturnRef, Operands::A { a: 0 });
    check(&program).unwrap();
}

#[test]
fn builtin_format_rejects_an_unused_operand_encoding() {
    let mut program = fixture(&[BuiltinType::I32], &[], BuiltinType::String);
    let body = &mut program.functions[0];
    body.refs
        .push(SlotType::Value(Ty::builtin(BuiltinType::String)));
    with_origin(
        body,
        Opcode::FormatBuiltin,
        Operands::Abc {
            a: 0,
            b: 0,
            c: 0x1f,
        },
    );
    with_origin(body, Opcode::ReturnRef, Operands::A { a: 0 });
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "invalid builtin formatting mode",
            ..
        })
    );
}

#[test]
fn identity_comparison_rejects_value_references() {
    let mut program = fixture(
        &[BuiltinType::String, BuiltinType::String],
        &[BuiltinType::Bool],
        BuiltinType::Bool,
    );
    let body = &mut program.functions[0];
    body.refs.extend(body.scalars.drain(..2));
    with_origin(body, Opcode::IdentityEq, Operands::Abc { a: 0, b: 0, c: 1 });
    with_origin(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "identity comparison requires object references",
            ..
        })
    );
}

#[test]
fn i64_comparison_and_loop_do_not_accept_i32_operands() {
    let mut program = fixture(
        &[BuiltinType::I64, BuiltinType::I32],
        &[BuiltinType::Bool],
        BuiltinType::Unit,
    );
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveScalar, Operands::Ab { a: 0, b: 0 });
    let cmp = emit(body, Opcode::LtI64, Operands::Abc { a: 2, b: 0, c: 1 });
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
    let body = &mut program.functions[0];
    body.words.truncate(cmp as usize);
    body.debug.origins.clear();
    with_origin(
        body,
        Opcode::ForLoopI64,
        Operands::ForLoop {
            index: 0,
            limit: 1,
            step: 1,
            offset: -1,
        },
    );
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
}

#[test]
fn dead_code_still_requires_known_supported_words() {
    let imm = Operands::AluImm {
        dst: 0,
        lhs: 0,
        imm: 1,
    };
    let mut program = fixture(&[], &[BuiltinType::I64], BuiltinType::Unit);
    for (opcode, operands) in [(Opcode::AddI64Imm, imm), (Opcode::SubI64Imm, imm)] {
        let body = &mut program.functions[0];
        body.words.clear();
        body.debug.origins.clear();
        with_origin(body, Opcode::ReturnUnit, Operands::None);
        with_origin(body, opcode, operands);
        with_origin(body, Opcode::ReturnUnit, Operands::None);
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "unsupported compact instruction",
                ..
            })
        );
    }
    for tag in [0x1c, 0xff] {
        program.functions[0].words[1] = CompactOp(tag);
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "invalid instruction word encoding",
                ..
            })
        );
    }
}

#[test]
fn every_return_bank_executes_without_a_source_map() {
    for (result, opcode, operands) in [
        (BuiltinType::Unit, Opcode::ReturnUnit, Operands::None),
        (BuiltinType::I32, Opcode::ReturnScalar, Operands::A { a: 0 }),
        (BuiltinType::String, Opcode::ReturnRef, Operands::A { a: 0 }),
    ] {
        let mut program = fixture(&[], &[], result);
        let body = &mut program.functions[0];
        if result != BuiltinType::Unit {
            let ty = Ty::builtin(result);
            body.signature.params.push(ty.clone());
            let bank = if result == BuiltinType::String {
                &mut body.refs
            } else {
                &mut body.scalars
            };
            bank.push(SlotType::Value(ty));
        }
        with_origin(body, opcode, operands);
        assert!(check(&program).is_ok());
        program.functions[0].debug.origins.clear();
        check(&program).unwrap();
    }
}

#[test]
fn a_source_origin_is_bounded_by_its_document() {
    let cancel = CancellationToken::default();
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    with_origin(&mut program.functions[0], Opcode::Trap, Operands::None);
    program.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "fixture.kgr".into(),
            byte_length: 40,
            fingerprint: [0; 32],
        }],
    });
    program.functions[0].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 12..40,
    };
    let admitted = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    assert_eq!(admitted.program().functions[0].debug.origins.len(), 1);
    program.functions[0].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 12..41,
    };
    let admitted = VerifiedCompactProgram::new(program, &cancel).unwrap();
    assert!(admitted.program().functions[0].debug.origins.is_empty());
}
