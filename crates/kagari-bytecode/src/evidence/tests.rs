mod jit_projection;
mod native;

use super::project_evidence;
use crate::{
    artifact::{CompactArtifact, CompactArtifactError, encode_unverified},
    program::ConstantOperand,
    program::ModuleRef,
    program::{
        CompactFunction, CompactModule, CompactProgram, DebugLocal, Origin, PcOrigin, TypedConstant,
    },
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{CompactOp, Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::{
        FieldDef, FnDecl, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
        native::NativeStorageLayout,
    },
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, PublicItem, TraitContract,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    source::{
        AuthoredDeclaration, AuthoredKind,
        manifest::{SourceDocumentAnchor, SourceManifest},
    },
    statics::{StaticContract, StaticDescriptor},
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
        CanonicalOperand, InitializerCode, SourceRecord, SourceToken, StaticInitializer,
        UnknownReason, UpdateEvidence,
    },
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
    visibility::Visibility,
};

fn program() -> CompactProgram {
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![module("main")],
        functions: Vec::new(),
        exports: Default::default(),
        source_manifest: None,
        update_evidence: UpdateEvidence {
            source_manifest: None,
            sources: Vec::new(),
            bodies: Vec::new(),
            initializers: Vec::new(),
            targets: Vec::new(),
            selections: Vec::new(),
        },
    }
}

fn module(name: &str) -> CompactModule {
    CompactModule {
        identity: ModuleIdentity::single_file(name),
        dependencies: Vec::new(),
        contract: Default::default(),
        external_types: Vec::new(),
        structures: Vec::new(),
        enumerations: Vec::new(),
        constants: Vec::new(),
        statics: Vec::new(),
        vtables: Vec::new(),
        native_imports: Vec::new(),
        host_fields: Vec::new(),
    }
}

fn add_body(
    program: &mut CompactProgram,
    module: usize,
    name: &str,
    result: BuiltinType,
) -> ConcreteFunctionIdentity {
    let module = &mut program.modules[module];
    let declaration = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, name, 0)
        .unwrap();
    let identity = ConcreteFunctionIdentity {
        declaration: declaration.clone(),
        generated: None,
        arguments: Vec::new(),
    };
    let signature = Signature {
        params: Vec::new(),
        result: Ty::builtin(result),
    };
    module.contract.named_declarations.push(NamedDeclaration {
        declaration: declaration.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: name.into(),
                params: Vec::new(),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                return_type: signature.result.clone(),
            },
        }),
    });
    program.functions.push(CompactFunction {
        identity: identity.clone(),
        signature: signature.clone(),
        refs: Vec::new(),
        scalars: Vec::new(),
        max_out_refs: 0,
        max_out_scalars: 0,
        is_async: false,
        words: Vec::new(),
        switches: Vec::new(),
        interface_calls: Vec::new(),
        debug: Default::default(),
    });
    program.update_evidence.bodies.push(BodyRecord {
        requirement: BodyRequirement {
            origin: identity.clone(),
            calls: Vec::new(),
        },
        classification: BodyClassification::Named(declaration.clone()),
        signature,
        captures: Vec::new(),
        initializer_code: None,
        actual_format: 0,
        actual_instructions: Vec::new(),
    });
    program.update_evidence.sources.push(SourceRecord {
        declaration,
        tokens: Vec::new(),
        inputs: Vec::new(),
        calls: Vec::new(),
        bodies: vec![identity.clone()],
    });
    identity
}

fn emit(body: &mut CompactFunction, opcode: Opcode, operands: Operands) {
    let pc = body.words.len() as u32;
    body.words
        .extend_from_slice(encode(opcode, operands).unwrap().as_words());
    body.debug.origins.push(PcOrigin {
        pc,
        origin: Origin::Synthetic,
    });
}

fn load_and_branch(body: &mut CompactFunction, index: u32, wide: bool) {
    body.words.clear();
    body.debug.origins.clear();
    emit(
        body,
        if wide {
            Opcode::LoadConstWide
        } else {
            Opcode::LoadConst
        },
        Operands::Index { reg: 0, index },
    );
    emit(
        body,
        if wide { Opcode::JumpLong } else { Opcode::Jump },
        Operands::Jump {
            offset: if wide { 2 } else { 1 },
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
}

fn assert_commitment_mismatch(program: &CompactProgram, cancel: &CancellationToken) {
    let delivery = encode_unverified(program, cancel).unwrap();
    assert!(matches!(
        CompactArtifact::from_bytes(&delivery, cancel),
        Err(CompactArtifactError::Verification(
            VerifyError::InvalidProduct("compact update evidence commitment")
        ))
    ));
}

#[test]
fn canonical_body_ignores_table_renumbering_and_word_width_but_not_payload() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "value", BuiltinType::I32);
    program.modules[0].constants = [7, 8]
        .map(|value| TypedConstant {
            ty: BuiltinType::I32,
            value: ConstantOperand::I32(value),
        })
        .into();
    program.functions[0]
        .scalars
        .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
    load_and_branch(&mut program.functions[0], 0, false);
    project_evidence(&mut program, &cancel).unwrap();
    assert!(program.update_evidence.bodies[0].initializer_code.is_none());
    let bytes = wire::encode(&program, &cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();

    let mut reserved = program.clone();
    reserved.functions[0].words[0] = CompactOp(0x1c);
    let bytes = wire::encode(&reserved, &cancel).unwrap();
    let mut reserved = wire::decode(&bytes, &cancel).unwrap();
    assert_eq!(reserved.functions[0].words[0], CompactOp(0x1c));
    assert_eq!(
        VerifiedCompactProgram::new(reserved.clone(), &cancel).unwrap_err(),
        VerifyError::InvalidProduct("invalid instruction word encoding")
    );
    let actual = reserved.update_evidence.bodies[0]
        .actual_instructions
        .clone();
    assert_eq!(
        project_evidence(&mut reserved, &cancel),
        Err(VerifyError::InvalidProduct(
            "compact evidence instruction encoding"
        ))
    );
    assert_eq!(
        reserved.update_evidence.bodies[0].actual_instructions,
        actual
    );

    program.modules[0].constants.swap(0, 1);
    load_and_branch(&mut program.functions[0], 1, true);
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    load_and_branch(&mut program.functions[0], 0, true);
    // A valid new word stream must not silently rewrite the producer's claim.
    assert_commitment_mismatch(&program, &cancel);
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );
}

#[test]
fn direct_call_evidence_binds_the_named_application_not_its_signature() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "caller", BuiltinType::Unit);
    let callee = add_body(&mut program, 0, "callee", BuiltinType::Unit);
    let alternate = add_body(&mut program, 0, "alternate", BuiltinType::Unit);
    let call = |target| Operands::CallDirect {
        ref_base: 0,
        scalar_base: 0,
        result: ResultSlot::Unit,
        target,
    };
    program.update_evidence.bodies[0]
        .requirement
        .calls
        .push(CallRequirement::Direct(alternate.clone()));
    emit(&mut program.functions[0], Opcode::CallDirect, call(1));
    for body in &mut program.functions {
        emit(body, Opcode::ReturnUnit, Operands::None);
    }
    project_evidence(&mut program, &cancel).unwrap();
    assert_eq!(
        program.update_evidence.bodies[0].requirement.calls,
        [
            CallRequirement::Direct(alternate),
            CallRequirement::Direct(callee)
        ]
    );
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();

    program.update_evidence.bodies.reverse();
    let delivery = encode_unverified(&program, &cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&delivery, &cancel).unwrap();
    assert_eq!(
        loaded.program().program().update_evidence,
        program.update_evidence
    );
    let mut missing_target = program.clone();
    missing_target.update_evidence.targets.pop();
    assert_commitment_mismatch(&missing_target, &cancel);

    let words = encode(Opcode::CallDirect, call(2)).unwrap();
    program.functions[0].words[..words.as_words().len()].copy_from_slice(words.as_words());
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );
}

#[test]
fn async_resume_evidence_requires_a_surviving_construction_and_exact_captures() {
    let cancel = CancellationToken::default();
    let mut program = program();
    let factory = add_body(&mut program, 0, "pending_sum", BuiltinType::I32);
    let output = Ty::builtin(BuiltinType::I32);
    let future_id = binding::future_declaration();
    let future = Ty::native_object(NominalTy {
        declaration: future_id.clone(),
        arguments: vec![output.clone()],
        associated_types: Default::default(),
    });
    let mut core = module("future");
    core.identity = future_id.module().clone();
    core.contract.public_items.push(PublicItem::Type(TypeDef {
        name: "Future".into(),
        kind: TypeDefKind::NativeStorage(NativeStorageLayout::Future),
        generic_params: vec![GenericParam {
            owner: (&future_id).into(),
            position: 0,
        }],
        bounds: Vec::new(),
        variants: Vec::new(),
        fields: Vec::new(),
    }));
    program.modules.push(core);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    let captures = vec![output.clone(), future.clone()];
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("function fixture")
    };
    declaration.signature.params = ["addend", "pending"]
        .into_iter()
        .zip(&captures)
        .map(|(name, ty)| Param {
            name: name.into(),
            mutable: false,
            ty: ty.clone(),
        })
        .collect();
    declaration.signature.return_type = future.clone();
    let body = &mut program.functions[0];
    body.signature.params.clone_from(&captures);
    body.signature.result = future.clone();
    body.refs = vec![SlotType::Value(future.clone()); 2];
    body.scalars = vec![SlotType::Value(output.clone())];
    body.max_out_refs = 1;
    body.max_out_scalars = 1;
    program.update_evidence.bodies[0].signature = body.signature.clone();
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 });
    emit(
        body,
        Opcode::MakeFuture,
        Operands::MakeFuture {
            ref_base: 2,
            scalar_base: 1,
            dst: 1,
            target: 1,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 1 });

    let resume = ConcreteFunctionIdentity {
        declaration: factory.declaration.parent().unwrap().clone(),
        generated: Some(
            GeneratedEntry::AsyncResume {
                factory: factory.clone().into(),
            }
            .into(),
        ),
        arguments: Vec::new(),
    };
    let mut body = CompactFunction {
        identity: resume.clone(),
        signature: Signature {
            params: captures.clone(),
            result: output.clone(),
        },
        refs: vec![
            SlotType::Value(future),
            SlotType::Cell(output.clone()),
            SlotType::Value(Ty::new(TyKind::Function {
                params: vec![],
                result: Box::new(Ty::builtin(BuiltinType::Unit)),
            })),
        ],
        scalars: vec![SlotType::Value(output.clone()); 3],
        max_out_refs: 1,
        max_out_scalars: 0,
        is_async: true,
        words: Vec::new(),
        switches: Vec::new(),
        interface_calls: Vec::new(),
        debug: Default::default(),
    };
    emit(
        &mut body,
        Opcode::MakeCellScalar,
        Operands::Ab { a: 1, b: 0 },
    );
    emit(&mut body, Opcode::MoveToOutRef, Operands::Ab { a: 3, b: 1 });
    emit(
        &mut body,
        Opcode::MakeClosure,
        Operands::MakeClosure {
            ref_base: 3,
            scalar_base: 0,
            dst: 2,
            target: 2,
        },
    );
    let await_pc = body.words.len() as u32;
    emit(
        &mut body,
        Opcode::Await,
        Operands::Await {
            future: 0,
            result: ResultSlot::Scalar(1),
        },
    );
    let call_pc = body.words.len() as u32;
    body.debug.locals.push(DebugLocal {
        name: "pending".into(),
        bank: SlotBank::Ref,
        slot: 0,
        pcs: await_pc..call_pc,
    });
    emit(
        &mut body,
        Opcode::CallClosure,
        Operands::CallClosure {
            receiver: 2,
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Unit,
        },
    );
    emit(
        &mut body,
        Opcode::ReadCellScalar,
        Operands::Ab { a: 1, b: 0 },
    );
    emit(
        &mut body,
        Opcode::AddI32,
        Operands::Abc { a: 2, b: 0, c: 1 },
    );
    emit(&mut body, Opcode::ReturnScalar, Operands::A { a: 2 });
    let mut evidence = program.update_evidence.bodies[0].clone();
    evidence.requirement.origin = resume.clone();
    evidence.classification = BodyClassification::Resume(factory.clone());
    evidence.signature = body.signature.clone();
    evidence.captures.clone_from(&captures);
    program.update_evidence.bodies.push(evidence);
    program.update_evidence.sources[0]
        .bodies
        .push(resume.clone());
    program.functions.push(body);
    let closure = add_cell_closure(&mut program, &resume, &output);

    project_evidence(&mut program, &cancel).unwrap();
    let bytes = wire::encode(&program, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let resume_id = FunctionRef::new(1);
    assert_eq!(
        verified.function(resume_id).unwrap().refs[1],
        SlotType::Cell(output.clone())
    );
    let parks = verified.park_liveness(resume_id).unwrap();
    // The closure and its cell cross Await. Invoking the closure is synchronous.
    assert_eq!(parks.len(), 1);
    assert_eq!(parks[0].pc, await_pc);
    assert_eq!(parks[0].ref_mask(), &[0b110]);
    assert_eq!(parks[0].watch_mask(), &[0b001]);
    let closure_id = FunctionRef::new(2);
    let entry = verified.closure_entry(closure_id).unwrap();
    assert_eq!(entry.captures(), &[SlotType::Cell(output)]);
    assert_eq!(entry.entry_pc(), 1);
    assert!(verified.park_liveness(closure_id).unwrap().is_empty());

    let evidence = &verified.program().update_evidence;
    assert_eq!(evidence.targets.len(), 1);
    assert_eq!(evidence.targets[0].function, FunctionRef::new(0));
    assert_eq!(evidence.bodies[1].captures, captures);
    assert!(
        evidence.bodies[1]
            .requirement
            .calls
            .contains(&CallRequirement::RetainedBody(closure.clone()))
    );
    assert_eq!(
        evidence.bodies[0].requirement.calls,
        [CallRequirement::RetainedBody(resume.clone())]
    );
    assert!(
        evidence.bodies[0]
            .actual_instructions
            .contains(&CanonicalInstruction {
                opcode: Opcode::MakeFuture as u32,
                operands: vec![
                    CanonicalOperand::Local(2),
                    CanonicalOperand::Local(1),
                    CanonicalOperand::Local(1),
                    CanonicalOperand::Application(resume.clone()),
                ],
            })
    );

    // A source-free encoding can still carry the authored-role manifest. Give
    // every origin a valid span so a bad kind fails on the role, not the span.
    let mut anchored = program.clone();
    anchored.update_evidence.source_manifest = Some(SourceManifest {
        documents: vec![SourceDocumentAnchor {
            modules: vec![anchored.modules[0].identity.clone()],
            uri: "main.kgr".into(),
            byte_length: 64,
            fingerprint: 0,
        }],
        declarations: vec![AuthoredDeclaration {
            declaration: factory.declaration,
            kind: AuthoredKind::AsyncFunction,
            document: 0,
            range: Span::new(0, 64),
            fingerprint: 0,
        }],
    });
    anchored
        .source_manifest
        .clone_from(&anchored.update_evidence.source_manifest);
    for body in &mut anchored.functions {
        for entry in &mut body.debug.origins {
            entry.origin = Origin::Source {
                file: 0,
                span: 1..2,
            };
        }
    }
    let bytes = wire::encode(&anchored, &cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let delivery = encode_unverified(&anchored, &cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&delivery, &cancel).unwrap();
    assert_eq!(
        loaded.program().program().update_evidence,
        anchored.update_evidence
    );
    anchored
        .update_evidence
        .source_manifest
        .as_mut()
        .unwrap()
        .declarations[0]
        .kind = AuthoredKind::Function;
    assert_commitment_mismatch(&anchored, &cancel);
    assert_eq!(
        VerifiedCompactProgram::new(anchored.clone(), &cancel).unwrap_err(),
        VerifyError::InvalidProduct("executable source manifest differs from update evidence")
    );
    anchored
        .source_manifest
        .clone_from(&anchored.update_evidence.source_manifest);
    assert_eq!(
        VerifiedCompactProgram::new(anchored, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact async factory authored role")
    );

    let mut bad_role = program.clone();
    bad_role.functions[0].is_async = true;
    assert_eq!(
        VerifiedCompactProgram::new(bad_role, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("unsupported compact body suspension role")
    );

    let mut bad_abi = program.clone();
    bad_abi.functions[1].signature.params.swap(0, 1);
    assert_eq!(
        VerifiedCompactProgram::new(bad_abi, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact async resume parameters")
    );

    let mut bad_result = program.clone();
    bad_result.functions[1].signature.result = Ty::builtin(BuiltinType::I64);
    assert_eq!(
        VerifiedCompactProgram::new(bad_result, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact async factory Future ABI")
    );

    let mut bad_parameter = program.clone();
    bad_parameter.functions[1].refs[0] = SlotType::Cell(captures[1].clone());
    assert_eq!(
        VerifiedCompactProgram::new(bad_parameter, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("parameter slot prefix type")
    );

    let mut bad_carrier = program.clone();
    bad_carrier.functions[2].refs[0] = SlotType::Cell(Ty::builtin(BuiltinType::I64));
    assert_eq!(
        VerifiedCompactProgram::new(bad_carrier, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("uninitialized or mistyped closure capture")
    );

    let mut bad_creator = program.clone();
    bad_creator.functions[2].identity.generated = Some(
        GeneratedEntry::Closure {
            owner: program.functions[0].identity.clone().into(),
            site: 0,
            kind: ClosureKind::Sync,
        }
        .into(),
    );
    assert_eq!(
        VerifiedCompactProgram::new(bad_creator, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("MakeClosure target must belong to this exact creator")
    );

    let mut async_closure = program.clone();
    async_closure.functions[2].identity.generated = Some(
        GeneratedEntry::Closure {
            owner: resume.clone().into(),
            site: 0,
            kind: ClosureKind::AsyncFactory,
        }
        .into(),
    );
    assert_eq!(
        VerifiedCompactProgram::new(async_closure, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("missing compact async closure resume")
    );

    let mut bad_captures = program.clone();
    bad_captures.update_evidence.bodies[1].captures.swap(0, 1);
    assert_commitment_mismatch(&bad_captures, &cancel);
    assert_eq!(
        VerifiedCompactProgram::new(bad_captures, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );
    let mut bad_parameters = program.clone();
    bad_parameters.update_evidence.bodies[2]
        .signature
        .params
        .clear();
    assert_commitment_mismatch(&bad_parameters, &cancel);

    // Returning the input Future at entry makes the construction unreachable,
    // but the exact surviving site still accounts for the retained resume.
    let mut dead_site = program.clone();
    let body = &mut dead_site.functions[0];
    let ret = encode(Opcode::ReturnRef, Operands::A { a: 0 }).unwrap();
    body.words.splice(..0, ret.as_words().iter().copied());
    for entry in &mut body.debug.origins {
        entry.pc += ret.as_words().len() as u32;
    }
    body.debug.origins.insert(
        0,
        PcOrigin {
            pc: 0,
            origin: Origin::Synthetic,
        },
    );
    project_evidence(&mut dead_site, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(dead_site, &cancel).unwrap();
    assert_eq!(
        verified.instructions(FunctionRef::new(0)).unwrap()[0].opcode,
        Opcode::ReturnRef
    );
    assert_eq!(
        verified.program().update_evidence.bodies[0]
            .requirement
            .calls,
        [CallRequirement::RetainedBody(resume)]
    );

    // The factory still has a valid Future to return, and all retained evidence
    // remains, but no instruction constructs the resume body anymore.
    let body = &mut program.functions[0];
    body.words.clear();
    body.debug.origins.clear();
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact Future body has no MakeFuture construction")
    );
}

fn add_cell_closure(
    program: &mut CompactProgram,
    owner: &ConcreteFunctionIdentity,
    payload: &Ty,
) -> ConcreteFunctionIdentity {
    let identity = ConcreteFunctionIdentity {
        declaration: owner.declaration.clone(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: owner.clone().into(),
                site: 0,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
    };
    let mut body = CompactFunction {
        identity: identity.clone(),
        signature: Signature {
            params: vec![],
            result: Ty::builtin(BuiltinType::Unit),
        },
        refs: vec![SlotType::Cell(payload.clone())],
        scalars: vec![SlotType::Value(payload.clone())],
        max_out_refs: 0,
        max_out_scalars: 0,
        is_async: false,
        words: vec![],
        switches: vec![],
        interface_calls: vec![],
        debug: Default::default(),
    };
    emit(&mut body, Opcode::CaptureRef, Operands::A { a: 0 });
    emit(
        &mut body,
        Opcode::LoadImmI,
        Operands::Imm { dst: 0, imm: 42 },
    );
    emit(
        &mut body,
        Opcode::WriteCellScalar,
        Operands::Ab { a: 0, b: 0 },
    );
    emit(&mut body, Opcode::ReturnUnit, Operands::None);
    let mut evidence = program.update_evidence.bodies[1].clone();
    evidence.requirement.origin = identity.clone();
    evidence.classification = BodyClassification::Closure(owner.clone());
    evidence.signature = Signature {
        params: vec![payload.clone()],
        result: body.signature.result.clone(),
    };
    evidence.captures = vec![payload.clone()];
    program.update_evidence.bodies.push(evidence);
    program.update_evidence.sources[0]
        .bodies
        .push(identity.clone());
    program.functions.push(body);
    identity
}

#[test]
fn catalog_does_not_accept_a_body_signature_from_evidence_alone() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "caller", BuiltinType::Unit);
    emit(
        &mut program.functions[0],
        Opcode::ReturnUnit,
        Operands::None,
    );
    project_evidence(&mut program, &cancel).unwrap();
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("function fixture")
    };
    declaration.signature.return_type = Ty::builtin(BuiltinType::I32);
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("linked type proofs")
    );
}

#[test]
fn catalog_requires_exact_reachable_owner_bindings_for_foreign_private_traits() {
    let cancel = CancellationToken::default();
    let mut program = program();
    program
        .modules
        .extend([module("importer"), module("owner")]);
    program.modules[0].dependencies = vec![ModuleRef::new(1), ModuleRef::new(2)];
    program.modules[1].dependencies.push(ModuleRef::new(2));
    let declaration = DefinitionId::root(program.modules[2].identity.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Marker", 0)
        .unwrap();
    let marker = Ty::interface(NominalTy {
        declaration: declaration.clone(),
        arguments: Vec::new(),
        associated_types: Default::default(),
    });
    let abi = TraitDef {
        name: "Marker".into(),
        associated_consts: Vec::new(),
        associated_types: Vec::new(),
        supertraits: Vec::new(),
        generic_params: Vec::new(),
        bounds: Vec::new(),
        methods: Vec::new(),
        conversion_adapter: None,
    };
    let contract = TraitContract {
        declaration: declaration.clone(),
        abi,
    };
    program.modules[2]
        .contract
        .trait_contracts
        .push(contract.clone());
    program.modules[1]
        .contract
        .trait_references
        .push(contract.clone());
    add_body(&mut program, 1, "accept", BuiltinType::Unit);
    let NamedContract::Function(accept) =
        &mut program.modules[1].contract.named_declarations[0].contract
    else {
        panic!("function fixture")
    };
    accept.signature.params.push(Param {
        name: "value".into(),
        mutable: false,
        ty: marker.clone(),
    });
    let body = &mut program.functions[0];
    body.signature.params.push(marker.clone());
    body.refs.push(SlotType::Value(marker));
    program.update_evidence.bodies[0].signature = body.signature.clone();
    emit(body, Opcode::ReturnUnit, Operands::None);
    project_evidence(&mut program, &cancel).unwrap();
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();

    let mut wrong_abi = program.clone();
    wrong_abi.modules[1].contract.trait_references[0]
        .abi
        .generic_params
        .push(GenericParam {
            owner: (&declaration).into(),
            position: 0,
        });
    assert_eq!(
        VerifiedCompactProgram::new(wrong_abi, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("external trait differs from its owner")
    );

    let mut outside_scope = program.clone();
    outside_scope.modules[1].dependencies.clear();
    assert_eq!(
        VerifiedCompactProgram::new(outside_scope, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("external trait differs from its owner")
    );

    program.modules[1].contract.trait_references.clear();
    assert_eq!(
        VerifiedCompactProgram::new(program.clone(), &cancel).unwrap_err(),
        VerifyError::InvalidProduct("linked type proofs")
    );

    program.modules[2].contract.trait_contracts.clear();
    program.modules[2]
        .contract
        .public_items
        .push(PublicItem::Trait(contract.abi));
    VerifiedCompactProgram::new(program, &cancel).unwrap();
}

#[test]
fn catalog_resolves_host_field_against_the_reachable_owner_schema() {
    let cancel = CancellationToken::default();
    let mut program = program();
    program.modules.push(module("native"));
    program.modules[0].dependencies.push(ModuleRef::new(1));
    add_body(&mut program, 0, "read", BuiltinType::I32);
    let owner = DefinitionId::root(program.modules[1].identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let host = Ty::host(owner.clone());
    let field = HostFieldRef::new(owner.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let definition = TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: Vec::new(),
        bounds: Vec::new(),
        variants: Vec::new(),
        fields: vec![FieldDef {
            host_policy: Some(HostFieldPolicy { readable: true }),
            visibility: Visibility::Public,
            name: "hp".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: false,
        }],
    };
    program.modules[1]
        .contract
        .public_items
        .push(PublicItem::Type(definition.clone()));
    program.modules[0].external_types.push(TypeDeclaration {
        declaration: owner,
        definition,
    });
    program.modules[0].host_fields.push(field);
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("function fixture")
    };
    declaration.signature.params.push(Param {
        name: "player".into(),
        mutable: false,
        ty: host.clone(),
    });
    let body = &mut program.functions[0];
    body.signature.params.push(host.clone());
    program.update_evidence.bodies[0].signature = body.signature.clone();
    body.refs.push(SlotType::Value(host));
    body.scalars
        .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
    emit(
        body,
        Opcode::HostGetFieldScalar,
        Operands::Field {
            receiver: 0,
            value: 0,
            field: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    project_evidence(&mut program, &cancel).unwrap();
    assert_eq!(
        program.update_evidence.bodies[0].requirement.calls,
        [CallRequirement::Unknown(UnknownReason::NativeReentry)]
    );
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();

    let mut missing_edge = program.clone();
    missing_edge.update_evidence.bodies[0]
        .requirement
        .calls
        .clear();
    assert_eq!(
        VerifiedCompactProgram::new(missing_edge, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );

    program.modules[0].external_types[0].definition.fields[0].mutable = true;
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("external type differs from its owner")
    );
}

#[test]
fn preserved_native_reentry_requires_a_field_both_visible_and_readable() {
    let cancel = CancellationToken::default();
    let mut program = program();
    program.modules.push(module("native"));
    program.modules[0].dependencies.push(ModuleRef::new(1));
    add_body(&mut program, 0, "empty", BuiltinType::Unit);
    emit(
        &mut program.functions[0],
        Opcode::ReturnUnit,
        Operands::None,
    );

    let declaration = DefinitionId::root(program.modules[1].identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let definition = TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: Vec::new(),
        bounds: Vec::new(),
        variants: Vec::new(),
        fields: [
            ("private", Visibility::Private, true),
            ("unreadable", Visibility::Public, false),
        ]
        .map(|(name, visibility, readable)| FieldDef {
            host_policy: Some(HostFieldPolicy { readable }),
            visibility,
            name: name.into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: false,
        })
        .into(),
    };
    program.modules[1]
        .contract
        .public_items
        .push(PublicItem::Type(definition.clone()));
    program.modules[0].external_types.push(TypeDeclaration {
        declaration,
        definition,
    });
    project_evidence(&mut program, &cancel).unwrap();
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();

    program.update_evidence.bodies[0]
        .requirement
        .calls
        .push(CallRequirement::Unknown(UnknownReason::NativeReentry));
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("missing checked String Display authority")
    );
}

#[test]
fn static_recipe_is_required_by_the_supplier_not_by_the_certificate() {
    let cancel = CancellationToken::default();
    let mut program = program();
    let mut identity = add_body(&mut program, 0, "value", BuiltinType::I32);
    let declaration = identity
        .declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Static, "value", 0)
        .unwrap();
    identity.declaration = declaration.clone();
    let module = &mut program.modules[0];
    module.contract.named_declarations.clear();
    module.statics.push(StaticDescriptor {
        contract: StaticContract {
            supplier: module.identity.clone(),
            declaration: declaration.clone(),
            name: "value".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: false,
            visibility: Visibility::Private,
        },
        initializer: FunctionRef::new(0),
    });
    let body = &mut program.functions[0];
    body.identity = identity.clone();
    body.scalars
        .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 7 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    let evidence = &mut program.update_evidence;
    evidence.bodies[0].classification = BodyClassification::StaticInitializer(declaration.clone());
    evidence.bodies[0].requirement.origin = identity.clone();
    evidence.sources[0].declaration = declaration.clone();
    evidence.sources[0].bodies[0] = identity;
    evidence.sources[0].tokens.push(SourceToken {
        kind: 0,
        text: "7".into(),
    });
    evidence
        .initializers
        .push(StaticInitializer { declaration });
    assert_eq!(
        project_evidence(&mut program, &cancel),
        Err(VerifyError::InvalidProduct("compact update evidence"))
    );
    let recipe = InitializerCode {
        format: 1,
        instructions: vec![CanonicalInstruction {
            opcode: Opcode::LoadImmI as u32,
            operands: vec![CanonicalOperand::Local(0), CanonicalOperand::Signed(7)],
        }],
    };
    program.update_evidence.bodies[0].initializer_code = Some(recipe.clone());
    project_evidence(&mut program, &cancel).unwrap();
    assert!(program.update_evidence.targets.is_empty());
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let delivery = encode_unverified(&program, &cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&delivery, &cancel).unwrap();
    assert_eq!(
        loaded.program().program().update_evidence.bodies[0].initializer_code,
        Some(recipe)
    );

    program.update_evidence.initializers.clear();
    assert_eq!(
        VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );
}
