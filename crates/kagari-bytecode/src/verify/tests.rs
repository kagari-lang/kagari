mod async_cases;
mod numeric_cases;
mod park_cases;
mod tail_cases;

use super::{
    Budget, VerifyError,
    operands::Slot,
    product::Product,
    structure::{VerifiedBody, verify_function},
};
use crate::{
    catalog::{callee, graph::Graph},
    program::ConstantOperand,
    program::ModuleRef,
    program::{
        CompactFunction, CompactModule, CompactProgram, DebugLocal, FuncDebugInfo, Origin,
        PcOrigin, SwitchCase, SwitchTable, TypedConstant,
    },
    word::{AggregateMember, CompactOp, DecodedInstruction, Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::{
        FieldDef, FnDecl, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::{
        ConcreteFunctionIdentity,
        named::{NamedContract, NamedDeclaration},
    },
    layout::{EnumLayout, EnumVariantLayout},
    source::{
        AuthoredDeclaration, AuthoredKind,
        manifest::{SourceDocumentAnchor, SourceManifest},
    },
    updates::UpdateEvidence,
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    variant::VariantShape,
    visibility::Visibility,
};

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
            identity,
            dependencies: vec![],
            contract: Default::default(),
            external_types: vec![],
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
            is_async: false,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: FuncDebugInfo::default(),
        }],
        exports: Default::default(),
        source_manifest: None,
        update_evidence: UpdateEvidence {
            source_manifest: None,
            sources: vec![],
            bodies: vec![],
            initializers: vec![],
            targets: vec![],
            selections: vec![],
        },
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
    let mut budget = Budget::new(&cancel);
    let closures = super::closures::collect(program, &cancel)?;
    let graph = Graph::new(program, &cancel)?;
    let mut product = Product::new(graph, &[], &closures, &[], &budget).unwrap();
    verify_function(&mut product, index, &mut budget)
}

#[test]
fn empty_construction_consumes_staged_inputs_and_enum_tag_has_exact_type() {
    let mut program = fixture(&[BuiltinType::I32], &[BuiltinType::U32], BuiltinType::U32);
    let module = &mut program.modules[0];
    let declaration = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Enum, "Either", 0)
        .unwrap();
    module.enumerations.push(EnumLayout {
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
    });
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped aggregate input"
        ))
    );

    let body = &mut program.functions[0];
    *body = rest;
    emit(body, Opcode::MoveToOutScalar, stage);
    append(body);
    assert!(check(&program).is_ok());

    let body = &mut program.functions[0];
    body.scalars[1] = SlotType::Value(Ty::builtin(BuiltinType::I32));
    body.signature.result = Ty::builtin(BuiltinType::I32);
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("read of uninitialized local"))
    );

    // Replace the explicit read with a watch on the same join.
    let body = &mut program.functions[0];
    body.signature.result = Ty::builtin(BuiltinType::Unit);
    body.words[ret as usize] = encode(Opcode::ReturnUnit, Operands::None)
        .unwrap()
        .as_words()[0];
    body.debug.locals.push(DebugLocal {
        name: "joined".into(),
        bank: SlotBank::Scalar,
        slot: 1,
        pcs: ret..ret + 1,
    });
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("watch of uninitialized local"))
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
    program.modules[0]
        .contract
        .named_declarations
        .push(NamedDeclaration {
            declaration: callee.identity.declaration.clone(),
            visibility: Visibility::Private,
            ambiguous_local_body: None,
            contract: NamedContract::Function(FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Script,
                signature: FnSignatureCore {
                    name: "callee".to_owned(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: vec![Param {
                        name: "arg".to_owned(),
                        ty: callee.signature.params[0].clone(),
                        mutable: false,
                    }],
                    return_type: callee.signature.result.clone(),
                },
            }),
        });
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
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        unreachable!()
    };
    declaration.signature.return_type = never;
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    let call_pc = body.words.len();
    call(body, 0);
    let trap_pc = with_origin(body, Opcode::Trap, Operands::None) as usize;
    check(&program).unwrap();
    check_body(&program, 1).unwrap();

    let mut returns = program.clone();
    returns.functions[1].words[0] = word(Opcode::ReturnUnit);
    assert_eq!(
        check_body(&returns, 1).unwrap_err(),
        VerifyError::InvalidProduct("return does not match signature")
    );

    let mut falls_through = program.clone();
    falls_through.functions[0].words[trap_pc] = word(Opcode::ReturnUnit);
    assert_eq!(
        check(&falls_through).unwrap_err(),
        VerifyError::InvalidProduct("Never operation lacks its trap continuation")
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
    assert_eq!(
        check(&program).unwrap_err(),
        VerifyError::InvalidProduct("Never operation has a destination")
    );
}

#[test]
fn impossible_formal_requires_a_trap_entry_and_cannot_be_supplied_by_a_window() {
    let mut program = call_fixture();
    let never = Ty::builtin(BuiltinType::Never);
    let callee = &mut program.functions[1];
    callee.signature.params[0] = never.clone();
    callee.scalars.clear();
    callee.words.clear();
    callee.debug.origins.clear();
    with_origin(callee, Opcode::Trap, Operands::None);
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        unreachable!()
    };
    declaration.signature.params[0].ty = never;
    check_body(&program, 1).unwrap();

    let mut returns = program.clone();
    returns.functions[1].words[0] = encode(Opcode::ReturnUnit, Operands::None)
        .unwrap()
        .as_words()[0];
    assert_eq!(
        check_body(&returns, 1).unwrap_err(),
        VerifyError::InvalidProduct("uninhabited entry must trap without a body")
    );

    let caller = &mut program.functions[0];
    emit(caller, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(caller, 0);
    with_origin(caller, Opcode::ReturnUnit, Operands::None);
    assert_eq!(
        check(&program).unwrap_err(),
        VerifyError::InvalidProduct("uninhabited outgoing window input")
    );
}

#[test]
fn direct_local_authority_is_scoped_to_the_declaring_body() {
    let mut program = call_fixture();
    let outer = program.functions[0].identity.clone();
    let local = outer
        .declaration
        .child(DefinitionKind::Function, "callee", 0)
        .unwrap();
    program.functions[1].identity.declaration = local.clone();
    program.modules[0].contract.named_declarations[0].declaration = local;
    let another = ConcreteFunctionIdentity {
        declaration: outer
            .declaration
            .parent()
            .unwrap()
            .child(DefinitionKind::Function, "other", 0)
            .unwrap(),
        arguments: vec![],
        generated: None,
    };
    let cancel = CancellationToken::default();
    let graph = Graph::new(&program, &cancel).unwrap();
    assert_eq!(
        callee(&graph, &outer, 0, 1).unwrap().identity,
        program.functions[1].identity
    );
    assert_eq!(
        callee(&graph, &another, 0, 1).unwrap_err(),
        VerifyError::InvalidProduct("direct call target must be a synchronous named script body")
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
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "uninitialized or mistyped call argument"
            ))
        );
    }

    let body = &mut program.functions[0];
    body.words.clear();
    body.debug.origins.clear();
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped call argument"
        ))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped call argument"
        ))
    );

    program.functions[0].words[1] = encode(Opcode::MoveScalar, Operands::Ab { a: 0, b: 2 })
        .unwrap()
        .as_words()[0];
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local register index"))
    );
}

#[test]
fn a_back_edge_can_invalidate_a_previous_window_proof() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::JumpBack, Operands::Jump { offset: -2 });
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped call argument"
        ))
    );

    let back_edge = &mut program.functions[0].words[3];
    *back_edge = encode(Opcode::JumpBack, Operands::Jump { offset: -3 })
        .unwrap()
        .as_words()[0];
    assert!(check(&program).is_ok());
}

#[test]
fn direct_call_checks_dependency_visibility_and_sync_body_kind() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    let named = program.modules[0]
        .contract
        .named_declarations
        .pop()
        .unwrap();
    let mut provider = program.modules[0].clone();
    provider.identity = ModuleIdentity::single_file("provider");
    let mut named = named;
    named.declaration = DefinitionId::root(provider.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "callee", 0)
        .unwrap();
    program.functions[1].identity.declaration = named.declaration.clone();
    provider.contract.named_declarations.push(named);
    program.modules.push(provider);
    // Both modules are installed, but only the root can initially see the provider.
    let mut root = program.modules[0].clone();
    root.identity = ModuleIdentity::single_file("root");
    root.dependencies = vec![ModuleRef::new(0), ModuleRef::new(1)];
    program.root = ModuleRef::new(2);
    program.modules.push(root);
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("direct call target dependency"))
    );

    program.modules[0].dependencies.push(ModuleRef::new(1));
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("direct call target visibility"))
    );

    program.modules[1].contract.named_declarations[0].visibility = Visibility::Public;
    assert!(check(&program).is_ok());
    program.functions[1].is_async = true;
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "direct call target must be a synchronous named script body"
        ))
    );
}

#[test]
fn an_unused_call_base_rejects_even_a_high_byte_with_zero_low_byte() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 256);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("nonzero unused call base"))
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
        emit(body, Opcode::Jump, Operands::Jump { offset: 2 });
        assert_eq!(emit(body, opcode, operands), 1);
        assert_eq!(with_origin(body, Opcode::ReturnUnit, Operands::None), 3);
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "branch target is not an instruction start"
            ))
        );

        program.functions[0].words[0] = encode(Opcode::Jump, Operands::Jump { offset: 1 })
            .unwrap()
            .as_words()[0];
        let decoded = check(&program).unwrap();
        assert_eq!(
            decoded
                .iter()
                .map(|instruction| instruction.start_pc)
                .collect::<Vec<_>>(),
            [0, 1, 3]
        );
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
    assert!(check(&program).is_ok());
    program.functions[0].switches[0].cases[0].offset = 2;
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "branch target is not an instruction start"
        ))
    );
    let case = &mut program.functions[0].switches[0].cases[0];
    case.offset = 3;
    case.choice.ty = BuiltinType::I16;
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("switch choice exact type"))
    );

    let body = &mut program.functions[0];
    body.switches[0].cases.clear();
    assert!(check(&program).is_ok());
    let body = &mut program.functions[0];
    body.signature.params[0] = Ty::builtin(BuiltinType::F64);
    body.scalars[0] = SlotType::Value(body.signature.params[0].clone());
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("switch selector type"))
    );
}

#[test]
fn host_field_access_checks_immediate_receiver_and_setter_policy() {
    let mut program = fixture(&[BuiltinType::I32], &[], BuiltinType::I32);
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let host = root.child(DefinitionKind::HostType, "Entity", 0).unwrap();
    let id = HostFieldRef::new(host.child(DefinitionKind::Field, "score", 0).unwrap()).unwrap();
    program.modules[0].external_types.push(TypeDeclaration {
        declaration: host.clone(),
        definition: TypeDef {
            name: "Entity".to_owned(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Hidden,
            }),
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields: vec![FieldDef {
                host_policy: Some(HostFieldPolicy { readable: true }),
                visibility: Visibility::Private,
                name: "score".to_owned(),
                ty: Ty::builtin(BuiltinType::I32),
                mutable: true,
            }],
        },
    });
    program.modules[0].host_fields.push(id);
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "host field receiver exact type"
        ))
    );

    program.functions[0].signature.params[1] = param;
    program.functions[0].refs[0] = slot;
    program.modules[0].external_types[0].definition.fields[0].mutable = false;
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("host field access"))
    );
}

#[test]
fn checked_i32_immediates_require_exact_slots_and_an_origin() {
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
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct("local operand exact type"))
        );
        program.functions[0].scalars[1] = SlotType::Value(Ty::builtin(BuiltinType::I32));
        program.functions[0].debug.origins.clear();
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "missing required instruction origin"
            ))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("read of uninitialized local"))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
    );
}

#[test]
fn wide_loop_requires_exactly_one_origin_at_the_non_executable_extension() {
    let mut program = fixture(&[BuiltinType::I32; 257], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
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
        origin: Origin::Synthetic,
    });
    let ret = with_origin(body, Opcode::ReturnUnit, Operands::None);
    let code = check(&program).unwrap();
    assert_eq!(code[1].for_loop_back_edge_origin_pc(), Some(ext as usize));
    assert_eq!(code[1].next_pc, ret as usize);
    assert!(code.iter().all(|op| op.start_pc != ext as usize));

    let mut missing = program.clone();
    missing.functions[0].debug.origins.remove(1);
    assert_eq!(
        check(&missing),
        Err(VerifyError::InvalidProduct(
            "missing required ForLoop back-edge origin"
        ))
    );

    let mut primary = program.clone();
    primary.functions[0].debug.origins[1].pc = lp + 1;
    assert_eq!(
        check(&primary),
        Err(VerifyError::InvalidProduct(
            "origin PC is not an increasing instruction start or ForLoop extension"
        ))
    );

    let mut duplicate = program;
    duplicate.functions[0].debug.origins.insert(
        1,
        PcOrigin {
            pc: ext,
            origin: Origin::Synthetic,
        },
    );
    assert_eq!(
        check(&duplicate),
        Err(VerifyError::InvalidProduct(
            "origin PC is not an increasing instruction start or ForLoop extension"
        ))
    );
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "origin PC is not an increasing instruction start or ForLoop extension"
        ))
    );
}

#[test]
fn string_slots_alone_do_not_authorize_builtin_display() {
    let mut program = fixture(&[BuiltinType::String], &[], BuiltinType::String);
    let body = &mut program.functions[0];
    body.refs.append(&mut body.scalars);
    with_origin(body, Opcode::DisplayString, Operands::Ab { a: 0, b: 0 });
    with_origin(body, Opcode::ReturnRef, Operands::A { a: 0 });
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "missing checked String Display authority"
        ))
    );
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "invalid builtin formatting mode"
        ))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "identity comparison requires object references"
        ))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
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
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "unsupported compact instruction"
            ))
        );
    }
    for tag in [0x1c, 0xff] {
        program.functions[0].words[1] = CompactOp(tag);
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "invalid instruction word encoding"
            ))
        );
    }
}

#[test]
fn every_return_bank_requires_an_origin() {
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
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "missing required instruction origin"
            ))
        );
    }
}

#[test]
fn a_required_origin_in_an_authored_body_uses_its_manifest_anchor() {
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    let body = &mut program.functions[0];
    with_origin(body, Opcode::Trap, Operands::None);
    let declaration = body.identity.declaration.clone();
    program.source_manifest = Some(SourceManifest {
        documents: vec![SourceDocumentAnchor {
            modules: vec![declaration.module().clone()],
            uri: "fixture.kgr".to_owned(),
            byte_length: 40,
            fingerprint: 0,
        }],
        declarations: vec![AuthoredDeclaration {
            declaration,
            kind: AuthoredKind::Declaration,
            document: 0,
            range: Span { start: 10, end: 30 },
            fingerprint: 0,
        }],
    });
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "synthetic origin for authored instruction"
        ))
    );
    program.functions[0].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 5..6,
    };
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "origin outside authored body anchor"
        ))
    );
    program.functions[0].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 12..20,
    };
    assert!(
        check(&program).is_ok(),
        "instruction origins use the executable manifest"
    );
}
