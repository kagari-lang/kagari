mod async_cases;

use super::{
    Budget, VerifyError,
    product::Product,
    structure::{VerifiedBody, verify_function},
};
use crate::{
    compact::{
        program::{
            CompactFunction, CompactModule, CompactProgram, DebugLocal, FuncDebugInfo, Origin,
            PcOrigin, SlotBank, SlotType, SwitchCase, SwitchTable, TypedConstant,
        },
        word::{CompactOp, DecodedInstruction, Opcode, Operands, ResultSlot, encode},
    },
    instruction::ConstantOperand,
    program::ModuleRef,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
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
    ty::Ty,
    visibility::Visibility,
};

fn fixture(params: &[BuiltinType], locals: &[BuiltinType], result: BuiltinType) -> CompactProgram {
    let identity = ModuleIdentity::single_file("fixture");
    let definition = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "entry", 0)
        .unwrap();
    CompactProgram {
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
            debug: FuncDebugInfo::default(),
        }],
        exports: Default::default(),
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
    let mut product = Product::new(program, &budget).unwrap();
    verify_function(&mut product, &program.functions[index], &mut budget)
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
fn call_requires_the_exact_slot_and_type_and_consumes_the_window() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert!(check(&program).is_ok());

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
    assert!(check(&program).is_ok());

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
        assert!(check_body(&program, 0).unwrap().park_liveness.is_none());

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
fn dead_code_still_requires_known_supported_words() {
    let imm = Operands::AluImm {
        dst: 0,
        lhs: 0,
        imm: 1,
    };
    let loop_ = Operands::ForLoop {
        index: 0,
        limit: 0,
        step: 1,
        offset: -1,
    };
    let mut program = fixture(&[], &[BuiltinType::I64], BuiltinType::Unit);
    for (opcode, operands) in [
        (Opcode::AddI64Imm, imm),
        (Opcode::SubI64Imm, imm),
        (
            Opcode::JumpIfLtI32,
            Operands::CompareBranch {
                lhs: 0,
                rhs: 0,
                invert: false,
                offset: 2,
            },
        ),
        (
            Opcode::JumpIfLtI32Imm,
            Operands::CompareBranchImm {
                lhs: 0,
                imm: 1,
                invert: false,
                offset: 2,
            },
        ),
        (Opcode::ForLoopI32, loop_),
        (Opcode::ForLoopI64, loop_),
    ] {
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
    program.functions[0].words[1] = CompactOp(0xff);
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "invalid instruction word encoding"
        ))
    );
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
    program.update_evidence.source_manifest = Some(SourceManifest {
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
    assert!(check(&program).is_ok());
}
