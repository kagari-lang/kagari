//! Independent entry, instrumentation and relocation through both execution routes.
use super::stripped::{build, engines, load, update};
use kagari::engine::{core_engine, source::SourceSession};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    edit::rewrite,
    program::{
        CompactFunction, CompactModule, CompactProgram, CompactTarget, CompactVTable, ModuleRef,
        contract::BodyRole,
    },
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_exec::{
    abi::representation::SlotType, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
};
use kagari_runtime::{
    compact::{LinkError, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_stdlib::portable;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};

#[cfg(all(feature = "jit-entry-counts", not(target_family = "wasm")))]
mod generated;

fn emit(body: &mut CompactFunction, opcode: Opcode, operands: Operands) {
    body.words
        .extend_from_slice(encode(opcode, operands).unwrap().as_words());
}

fn producer() -> CompactProgram {
    let module = ModuleIdentity::single_file("producer");
    let owner = DefinitionId::root(module.clone()).unwrap();
    let module = CompactModule {
        realization_of: None,
        identity: module,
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
    };
    let int = Ty::builtin(BuiltinType::I32);
    let mut functions = vec![];
    for (name, value) in [
        ("start", None),
        ("original", Some(20)),
        ("replacement", Some(40)),
    ] {
        let declaration = owner.child(DefinitionKind::Function, name, 0).unwrap();
        let mut body = CompactFunction {
            identity: ConcreteFunctionIdentity {
                declaration,
                arguments: vec![],
                generated: None,
            },
            signature: Signature {
                params: vec![],
                result: int.clone(),
            },
            refs: vec![],
            scalars: vec![SlotType::Value(int.clone())],
            max_out_refs: 0,
            max_out_scalars: 0,
            role: BodyRole::Ordinary,
            access: Visibility::Public,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: Default::default(),
        };
        if let Some(imm) = value {
            body.refs
                .push(SlotType::Value(Ty::array(Box::new(int.clone()))));
            emit(&mut body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm });
            body.max_out_scalars = 1;
            emit(
                &mut body,
                Opcode::MoveToOutScalar,
                Operands::Ab { a: 1, b: 0 },
            );
            emit(
                &mut body,
                Opcode::MakeArrayScalar,
                Operands::MakeArray {
                    dst: 0,
                    base: 1,
                    count: 1,
                },
            );
        } else {
            body.scalars.extend([
                SlotType::Value(int.clone()),
                SlotType::Value(Ty::builtin(BuiltinType::Bool)),
            ]);
            emit(
                &mut body,
                Opcode::LoadImmI,
                Operands::Imm { dst: 1, imm: 0 },
            );
            emit(&mut body, Opcode::EqI32, Operands::Abc { a: 2, b: 1, c: 1 });
            emit(
                &mut body,
                Opcode::JumpIfTrue,
                Operands::Branch {
                    condition: 2,
                    offset: 2,
                },
            );
            emit(&mut body, Opcode::Trap, Operands::None);
            emit(
                &mut body,
                Opcode::CallDirect,
                Operands::CallDirect {
                    ref_base: 0,
                    scalar_base: 0,
                    result: ResultSlot::Scalar(0),
                    target: 1,
                },
            );
            emit(
                &mut body,
                Opcode::AddI32,
                Operands::Abc { a: 0, b: 0, c: 1 },
            );
        }
        emit(&mut body, Opcode::ReturnScalar, Operands::A { a: 0 });
        functions.push(body);
    }
    CompactProgram {
        root: ModuleRef::new(0),
        modules: vec![module],
        functions,
        source_manifest: None,
        overflow: Default::default(),
        entry: Some(FunctionRef::new(0)),
        reflection: None,
        reload: None,
    }
}

#[test]
fn instrument_a_branch_and_allocating_call_without_source() {
    let cancel = CancellationToken::default();
    let artifact = |input| {
        CompactArtifact::from_verified(
            VerifiedCompactProgram::new(input, &cancel).unwrap(),
            &cancel,
        )
        .unwrap()
    };
    let standalone = artifact(producer()).to_bytes(&cancel).unwrap();
    let mut input = producer();
    input.reload = Some(Default::default());
    let bytes = artifact(input).to_bytes(&cancel).unwrap();
    let mut edited = load(&bytes, &cancel).program().clone();
    let tick = (
        Opcode::AddI32Imm,
        Operands::AluImm {
            dst: 1,
            lhs: 1,
            imm: 1,
        },
    );
    rewrite(&mut edited.functions[0], &cancel, |op| {
        match op.operands {
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result,
                ..
            } => vec![
                tick,
                (
                    op.opcode,
                    Operands::CallDirect {
                        ref_base,
                        scalar_base,
                        result,
                        target: 2,
                    },
                ),
                tick,
            ],
            // Enlarge the skipped block. A stale displacement now enters Trap.
            _ if op.opcode == Opcode::Trap => vec![tick, (op.opcode, op.operands)],
            _ => vec![(op.opcode, op.operands)],
        }
    })
    .unwrap();
    let changed = artifact(edited).to_application_bytes(&cancel).unwrap();
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        let shared = engine
            .link(load(&bytes, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let fresh = engine
            .link(load(&standalone, &cancel), &cancel)
            .unwrap()
            .into_shared();
        assert!(matches!(
            update(&fresh, &bytes, &cancel),
            Err(LinkError::MissingReloadContract)
        ));
        assert!(matches!(
            update(&shared, &standalone, &cancel),
            Err(LinkError::MissingReloadContract)
        ));
        shared
            .publish(update(&shared, &bytes, &cancel).unwrap())
            .unwrap();
        for (input, expected) in [(&standalone, 20), (&changed, 42)] {
            let linked = engine.link(load(input, &cancel), &cancel).unwrap();
            let mut actor = linked.runtime(Default::default());
            assert_eq!(
                actor.run_entry(&cancel).unwrap().scalar::<i32>(),
                Some(expected)
            );
            assert_eq!(actor.jit_entries() > 0, jit);
        }
    }
}

#[test]
fn final_script_targets_control_direct_and_dynamic_calls() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let initial = build(
        &session,
        "memory:///retarget.kgr",
        include_str!("../fixtures/embedding/retarget.kgr"),
    )
    .to_bytes(&cancel)
    .unwrap();
    let mut draft = load(&initial, &cancel).program().clone();
    let function = |name| {
        draft
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap()
    };
    let score = function("score");
    let from = function("original");
    let raw = function("snapshot_raw");
    let pack = |graph| {
        CompactArtifact::from_verified(
            VerifiedCompactProgram::new(graph, &cancel).unwrap(),
            &cancel,
        )
        .unwrap()
        .to_bytes(&cancel)
        .unwrap()
    };
    rewrite(&mut draft.functions[score], &cancel, |mut op| {
        if let Operands::CallDirect { target, .. } = &mut op.operands
            && *target as usize == from
        {
            *target = raw as u32;
        }
        vec![(op.opcode, op.operands)]
    })
    .unwrap();
    let direct = pack(draft.clone());
    let CompactVTable::Definition(table) = &mut draft.modules[draft.root.index()].vtables[0] else {
        panic!("local table")
    };
    table.targets[0] = CompactTarget::Function(FunctionRef::new(raw));
    let dynamic = pack(draft);
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        let linked = |bytes: &[u8]| {
            engine
                .link(load(bytes, &cancel), &cancel)
                .unwrap()
                .into_shared()
        };
        let program = linked(&initial);
        let handle = program.bind::<(), i32>("score").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(handle, ()).unwrap(), 4041);
        program
            .publish(update(&program, &direct, &cancel).unwrap())
            .unwrap();
        assert_eq!(actor.call(handle, ()).unwrap(), 4241);
        assert!(matches!(
            update(&program, &dynamic, &cancel),
            Err(LinkError::IncompatibleInterface { .. })
        ));
        assert_eq!(actor.call(handle, ()).unwrap(), 4241);
        let fresh = linked(&dynamic);
        let mut actor = fresh.runtime(Default::default());
        assert_eq!(
            actor
                .call(fresh.bind::<(), i32>("score").unwrap(), ())
                .unwrap(),
            4242
        );
        assert_eq!(actor.jit_entries() > 0, jit);
    }
}

#[test]
fn instrumentation_counts_faulting_entries_and_keeps_pending_roots() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let bytes = build(
        &session,
        "memory:///instrument.kgr",
        include_str!("../fixtures/embedding/instrument.kgr"),
    )
    .to_bytes(&cancel)
    .unwrap();
    let mut draft = load(&bytes, &cancel).program().clone();
    let target = draft
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("enter"))
        .unwrap() as u32;
    let run = draft
        .functions
        .iter_mut()
        .find(|body| body.identity.declaration.name() == Some("run"))
        .unwrap();
    rewrite(run, &cancel, |instruction| {
        let mut result = Vec::new();
        if instruction.start_pc == 0 {
            result.push((
                Opcode::CallDirect,
                Operands::CallDirect {
                    ref_base: 0,
                    scalar_base: 0,
                    target,
                    result: ResultSlot::Unit,
                },
            ));
        }
        result.push((instruction.opcode, instruction.operands));
        result
    })
    .unwrap();
    for strip in [false, true] {
        if strip {
            draft.source_manifest = None;
            for body in &mut draft.functions {
                body.debug = Default::default();
            }
        }
        let verified = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
        let bytes = CompactArtifact::from_verified(verified, &cancel)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
        for (engine, jit) in engines(|| {
            portable::installation(Default::default(), &cancel)
                .unwrap()
                .into_engine()
        }) {
            let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
            let count = program.bind::<(), i32>("count").unwrap();
            let run = program.bind::<(i32,), i32>("run").unwrap();
            // 64 arrays of 256 integers exceed the entire heap several times.
            let mut actor = program.runtime(RuntimeLimits {
                max_heap_bytes: 8192,
                ..Default::default()
            });
            assert_eq!(actor.call(run, (-1,)).unwrap(), 0);
            assert_eq!(actor.call(count, ()).unwrap(), 1);
            let before = actor.jit_entries();
            assert_eq!(actor.call(run, (0,)).unwrap(), 2122);
            assert_eq!(actor.jit_entries() > before, jit);
            assert_eq!(actor.call(count, ()).unwrap(), 2);
            let before = actor.jit_entries();
            assert_eq!(
                actor.call(run, (1,)).unwrap_err().kind(),
                RuntimeErrorKind::IndexOutOfBounds
            );
            assert_eq!(actor.jit_entries() > before, jit);
            assert_eq!(actor.call(count, ()).unwrap(), 3);
        }
    }
}
