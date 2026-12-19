mod jit_projection;

use super::code;
use crate::{
    artifact::{CompactArtifact, encode_unverified},
    program::{
        CompactFunction, CompactModule, CompactProgram, ConstantOperand, DebugLocal, ModuleRef,
        Origin, PcOrigin, TypedConstant,
        contract::{BodyRole, Key, Layout, ServiceRole, Shape},
        sections::{Diagnostics, Document},
    },
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    updates::limits::Budget,
};
use kagari_types::{
    callable::Signature,
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::assert_matches;

fn selected(program: &CompactProgram, cancel: &CancellationToken) -> code::Body {
    let product = VerifiedCompactProgram::new(program.clone(), cancel).unwrap();
    code::body(
        &product,
        FunctionRef::new(0),
        &mut Budget::new(Default::default(), cancel).unwrap(),
    )
    .unwrap()
}

fn program() -> CompactProgram {
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![module("main")],
        functions: Vec::new(),
        entry: None,
        source_manifest: Some(Diagnostics::default()),
        reload: Some(Default::default()),
        reflection: None,
    }
}

fn module(name: &str) -> CompactModule {
    CompactModule {
        realization_of: None,
        identity: ModuleIdentity::single_file(name),
        dependencies: Vec::new(),
        layouts: vec![],
        interfaces: vec![],
        exports: vec![],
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
    program.functions.push(CompactFunction {
        identity: identity.clone(),
        signature,
        refs: Vec::new(),
        scalars: Vec::new(),
        max_out_refs: 0,
        max_out_scalars: 0,
        access: Visibility::Private,
        role: BodyRole::Ordinary,
        words: Vec::new(),
        switches: Vec::new(),
        interface_calls: Vec::new(),
        debug: Default::default(),
    });
    identity
}

fn emit(body: &mut CompactFunction, opcode: Opcode, operands: Operands) {
    let pc = body.words.len() as u32;
    body.words
        .extend_from_slice(encode(opcode, operands).unwrap().as_words());
    if matches!(opcode, Opcode::CaptureScalar | Opcode::CaptureRef) {
        return;
    }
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
    let actual = selected(&program, &cancel);
    program.modules[0].constants.swap(0, 1);
    load_and_branch(&mut program.functions[0], 1, true);
    assert_eq!(selected(&program, &cancel), actual);
    load_and_branch(&mut program.functions[0], 0, true);
    let loaded =
        CompactArtifact::from_bytes(&encode_unverified(&program, &cancel).unwrap(), &cancel)
            .unwrap();
    assert_ne!(selected(loaded.program().program(), &cancel), actual);
}

#[test]
fn direct_call_evidence_binds_the_named_application_not_its_signature() {
    let cancel = CancellationToken::default();
    let mut program = program();
    add_body(&mut program, 0, "caller", BuiltinType::Unit);
    add_body(&mut program, 0, "callee", BuiltinType::Unit);
    add_body(&mut program, 0, "alternate", BuiltinType::Unit);
    let call = |target| Operands::CallDirect {
        ref_base: 0,
        scalar_base: 0,
        result: ResultSlot::Unit,
        target,
    };
    emit(&mut program.functions[0], Opcode::CallDirect, call(1));
    for body in &mut program.functions {
        emit(body, Opcode::ReturnUnit, Operands::None);
    }
    let original = selected(&program, &cancel);
    let words = encode(Opcode::CallDirect, call(2)).unwrap();
    program.functions[0].words[..words.as_words().len()].copy_from_slice(words.as_words());
    assert_ne!(selected(&program, &cancel), original);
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
    core.layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Service {
            ty: future.clone(),
            role: ServiceRole::Future,
            binding: Key {
                owner: core.identity.clone(),
                symbol: "Future".into(),
                arguments: vec![output.clone()],
            },
        },
    });
    program.modules.push(core);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    let captures = vec![output.clone(), future.clone()];
    let body = &mut program.functions[0];
    body.signature.params.clone_from(&captures);
    body.signature.result = future.clone();
    body.refs = vec![SlotType::Value(future.clone()); 2];
    body.scalars = vec![SlotType::Value(output.clone())];
    body.max_out_refs = 1;
    body.max_out_scalars = 1;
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
        declaration: factory
            .declaration
            .parent()
            .unwrap()
            .child(DefinitionKind::Function, "resume", 0)
            .unwrap(),
        generated: None,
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
        access: Visibility::Private,
        role: BodyRole::Resume,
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
    program.functions.push(body);
    add_cell_closure(&mut program, &resume, &output);

    // The hand-built Future module matches the installed core image, so a
    // standalone delivery borrows its record and emits the platform file
    // separately. Roundtrip the root with that dependency.
    let catalog = wire::archive::installed();
    let files = wire::archive::encode(
        &program,
        wire::archive::Delivery::Package,
        catalog,
        0,
        &cancel,
    )
    .unwrap();
    let payloads: Vec<&[u8]> = files[1..]
        .iter()
        .map(|file| file.bytes.as_slice())
        .collect();
    let decoded = wire::archive::decode(&files[0].bytes, &payloads, catalog, 0, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(decoded.program, &cancel).unwrap();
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

    let children = code::lexical(
        &verified,
        vec![FunctionRef::new(0)],
        &mut Budget::new(Default::default(), &cancel).unwrap(),
    )
    .unwrap();
    assert_eq!(children.len(), 3);
    let mut anchored = program.clone();
    anchored.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "main.kgr".into(),
            byte_length: 64,
            fingerprint: [0; 32],
        }],
    });
    for body in &mut anchored.functions {
        for entry in &mut body.debug.origins {
            entry.origin = Origin::Source {
                file: 0,
                span: 1..2,
            };
        }
    }
    add_body(&mut anchored, 0, "instrument", BuiltinType::Unit);
    let extra = anchored.functions.last_mut().unwrap();
    emit(extra, Opcode::ReturnUnit, Operands::None);
    extra.debug.origins.clear();
    let files = wire::archive::encode(
        &anchored,
        wire::archive::Delivery::Package,
        catalog,
        0,
        &cancel,
    )
    .unwrap();
    let payloads: Vec<&[u8]> = files[1..]
        .iter()
        .map(|file| file.bytes.as_slice())
        .collect();
    let decoded = wire::archive::decode(&files[0].bytes, &payloads, catalog, 0, &cancel).unwrap();
    VerifiedCompactProgram::new(decoded.program, &cancel).unwrap();
    let artifact = CompactArtifact::from_verified(
        VerifiedCompactProgram::new(anchored.clone(), &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let parts = artifact.to_packages(&cancel).unwrap();
    let deps: Vec<&[u8]> = parts[1..]
        .iter()
        .map(|part| part.bytes.as_slice())
        .collect();
    let loaded =
        CompactArtifact::from_bytes_with_dependencies(&parts[0].bytes, &deps, &cancel).unwrap();
    let result = loaded.program().program();
    assert_eq!(result.source_manifest, anchored.source_manifest);
    assert!(result.reload.is_some());
    assert_eq!(result.functions[3].identity, anchored.functions[3].identity);
    assert!(result.functions[3].debug.origins.is_empty());

    let mut bad_role = program.clone();
    bad_role.functions[1].role = BodyRole::Ordinary;
    assert_matches!(
        VerifiedCompactProgram::new(bad_role, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "MakeFuture target must be a local resume body",
            ..
        }
    );

    let mut bad_result = program.clone();
    bad_result.functions[1].signature.result = Ty::builtin(BuiltinType::I64);
    assert_matches!(
        VerifiedCompactProgram::new(bad_result, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "MakeFuture destination must be exact Future of body result",
            ..
        }
    );

    let mut bad_parameter = program.clone();
    bad_parameter.functions[1].refs[0] = SlotType::Cell(captures[1].clone());
    assert_matches!(
        VerifiedCompactProgram::new(bad_parameter, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "parameter slot prefix type",
            ..
        }
    );

    let mut bad_carrier = program.clone();
    bad_carrier.functions[2].refs[0] = SlotType::Cell(Ty::builtin(BuiltinType::I64));
    assert_matches!(
        VerifiedCompactProgram::new(bad_carrier, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped closure capture",
            ..
        }
    );
}

fn add_cell_closure(
    program: &mut CompactProgram,
    owner: &ConcreteFunctionIdentity,
    payload: &Ty,
) -> ConcreteFunctionIdentity {
    let identity = ConcreteFunctionIdentity {
        declaration: owner
            .declaration
            .parent()
            .unwrap()
            .child(DefinitionKind::Function, "closure", 0)
            .unwrap(),
        arguments: vec![],
        generated: None,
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
        access: Visibility::Private,
        role: BodyRole::Captured,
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
    program.functions.push(body);
    identity
}
