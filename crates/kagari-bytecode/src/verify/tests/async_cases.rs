use super::{call_fixture, check, check_body, emit, fixture, with_origin};
use crate::{
    patch::{Function, Part, Patch},
    program::{
        CompactFunction, CompactProgram, DebugLocal, LocalKind, ModuleRef, Origin, PcOrigin,
        contract::{BodyRole, Key, Layout, ServiceRole, Shape},
        sections::Diagnostics,
    },
    verify::{
        Record, Site, VerifiedCompactProgram, VerifyError,
        operands::{Outgoing, Slot},
    },
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType::{Bool, I32, I64, Never, String, Unit},
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::{assert_matches, num::NonZeroUsize};

#[test]
fn capture_bank_is_independent_of_signature_expansion() {
    let mut program = fixture(&[I32], &[], I32);
    let body = &mut program.functions[0];
    body.role = BodyRole::Captured;
    body.scalars.resize(4097, SlotType::Value(Ty::builtin(I32)));
    for a in 0..4096 {
        emit(body, Opcode::CaptureScalar, Operands::A { a });
    }
    emit(body, Opcode::ReturnScalar, Operands::A { a: 4096 });
    let decoded = check(&program).unwrap();
    assert_eq!(decoded.last().unwrap().opcode, Opcode::ReturnScalar);
}

fn future(payload: Ty) -> Ty {
    Ty::native_object(NominalTy {
        declaration: future_declaration(),
        arguments: vec![payload],
        associated_types: Default::default(),
    })
}

pub(super) fn install_futures(program: &mut CompactProgram) {
    let id = future_declaration();
    let mut services = Vec::new();
    for body in &program.functions {
        for slot in &body.refs {
            let ty = slot.semantic_type();
            if let TyKind::NativeObject(item) = ty.kind()
                && item.declaration == id
                && !services.iter().any(|layout: &Layout| layout.ty() == *ty)
            {
                services.push(Layout {
                    access: Visibility::Public,
                    shape: Shape::Service {
                        ty: ty.clone(),
                        binding: Key {
                            owner: id.module().clone(),
                            symbol: "Future".into(),
                            arguments: item.arguments.clone(),
                        },
                        role: ServiceRole::Future,
                    },
                });
            }
        }
    }
    if !services.is_empty() {
        let mut owner = fixture(&[], &[], Unit).modules.remove(0);
        owner.identity = id.module().clone();
        owner.layouts = services;
        let index = ModuleRef::new(program.modules.len());
        program.modules[0].dependencies.push(index);
        program.modules.push(owner);
    }
}

fn mark_resume(body: &mut CompactFunction) {
    body.role = BodyRole::Resume;
    body.identity.declaration = DefinitionId::root(body.identity.module().clone())
        .unwrap()
        .child(DefinitionKind::Function, "resume", 0)
        .unwrap();
}

fn await_(body: &mut CompactFunction, future: u32, result: ResultSlot) -> u32 {
    with_origin(body, Opcode::Await, Operands::Await { future, result })
}

fn await_fixture(payload: Ty) -> CompactProgram {
    let mut program = fixture(&[], &[], Unit);
    let body = &mut program.functions[0];
    let awaitable = future(payload);
    body.signature.params.push(awaitable.clone());
    body.refs.push(SlotType::Value(awaitable));
    mark_resume(body);
    program
}

#[test]
fn rebuild_preserves_watch_roots_and_rederives_program_roots_for_changed_captures() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let module = &mut program.modules[0];
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let host = Ty::host(root.child(DefinitionKind::HostType, "Handle", 0).unwrap());
    module.layouts.push(Layout {
        access: Visibility::Private,
        shape: Shape::Service {
            ty: host.clone(),
            role: ServiceRole::Host,
            binding: Key {
                owner: module.identity.clone(),
                symbol: "Handle".into(),
                arguments: vec![],
            },
        },
    });
    let body = &mut program.functions[0];
    let value = SlotType::Value(host.clone());
    body.refs.insert(0, value.clone());
    body.signature.params.push(host.clone());
    body.signature.result = host.clone();
    body.refs.resize(65, value.clone());
    emit(body, Opcode::CaptureRef, Operands::A { a: 0 });
    let mut changed = body.clone();
    let cell = SlotType::Cell(host);
    changed.refs[0] = cell.clone();
    with_origin(
        &mut changed,
        Opcode::ReadCellRef,
        Operands::Ab { a: 0, b: 64 },
    );
    for (body, result) in [(body, 0), (&mut changed, 64)] {
        let first = await_(body, 1, ResultSlot::Unit);
        await_(body, 1, ResultSlot::Unit);
        let end = with_origin(body, Opcode::ReturnRef, Operands::A { a: result });
        body.debug.locals.push(DebugLocal {
            name: "watched".into(),
            bank: SlotBank::Ref,
            slot: 2,
            pcs: first..end,
            kind: LocalKind::Parameter,
            mutable: false,
            depth: 0,
        });
    }
    let mut ordinary = fixture(&[], &[], Unit).functions.remove(0);
    with_origin(&mut ordinary, Opcode::ReturnUnit, Operands::None);
    program.functions.push(ordinary.clone());
    program.source_manifest = Some(Diagnostics { documents: vec![] });
    install_futures(&mut program);
    let cancel = CancellationToken::default();
    let rebuild = |image: VerifiedCompactProgram, replacement: CompactFunction| {
        let patch = Patch {
            modules: vec![Part::new(replacement.identity.module().clone())],
            functions: vec![Function::Replace(replacement)],
            ..Patch::default()
        };
        image
            .rebuild(patch, &Default::default(), NonZeroUsize::MIN, &cancel)
            .unwrap()
    };
    let id = FunctionRef::new(0);
    let image = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let image = rebuild(image, ordinary);
    assert_eq!(image.closure_entry(id).unwrap().captures(), &[value]);
    let parks = image.park_liveness(id).unwrap();
    assert_eq!(parks.len(), 2);
    // Only the first continuation reuses the pending operand in r1.
    assert_eq!(parks[0].words(0), [0b011, 0b100]);
    assert_eq!(parks[1].words(0), [0b001, 0b100]);
    assert_eq!(parks[1].words(1), [0, 0]);

    // After the cell read the proxy in r64, not the cell in r0, is live.
    let image = rebuild(image, changed);
    assert_eq!(image.closure_entry(id).unwrap().captures(), &[cell]);
    let parks = image.park_liveness(id).unwrap();
    assert_eq!(parks.len(), 2);
    assert_eq!(parks[0].words(0), [0b010, 0b100]);
    assert_eq!(parks[1].words(0), [0, 0b100]);
    for park in parks {
        assert_eq!(park.words(1), [1, 0]);
    }
}

#[test]
fn never_await_requires_no_destination_and_a_trap_continuation() {
    let check_await = |result, continuation, expected| {
        let mut program = await_fixture(Ty::builtin(Never));
        let body = &mut program.functions[0];
        body.scalars.push(SlotType::Value(Ty::builtin(I32)));
        await_(body, 0, result);
        with_origin(body, continuation, Operands::None);
        match expected {
            None => {
                check(&program).unwrap();
            }
            Some(expected) => {
                assert_matches!(check(&program), Err(VerifyError::InvalidProduct { reason, .. }) if reason == expected)
            }
        }
    };
    check_await(ResultSlot::Unit, Opcode::Trap, None);
    check_await(
        ResultSlot::Unit,
        Opcode::ReturnUnit,
        Some("Never operation lacks its trap continuation"),
    );
    check_await(
        ResultSlot::Scalar(0),
        Opcode::Trap,
        Some("Never operation has a destination"),
    );
}

#[test]
fn await_requires_resume_role_and_result_bank() {
    let mut program = await_fixture(Ty::builtin(I32));
    let body = &mut program.functions[0];
    body.scalars = vec![SlotType::Value(Ty::builtin(I32))];
    let pc = await_(body, 0, ResultSlot::Scalar(0));
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    let parks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(parks.len(), 1);
    assert_eq!(parks[0].pc, pc);
    assert_eq!(parks[0].words(0)[0], 0);

    let mut named = program.clone();
    named.functions[0].role = BodyRole::Ordinary;
    assert_matches!(
        check(&named),
        Err(VerifyError::InvalidProduct {
            reason: "Await outside a Future body",
            ..
        })
    );

    let task = |module| {
        Ty::native_object(NominalTy {
            declaration: DefinitionId::root(module)
                .unwrap()
                .child(DefinitionKind::NativeType, "Task", 0)
                .unwrap(),
            arguments: vec![Ty::builtin(I32)],
            associated_types: Default::default(),
        })
    };
    let module = ModuleIdentity::new("kagari-core", ["task"]).unwrap();
    let operand = task(module.clone());
    let TyKind::NativeObject(nominal) = operand.kind() else {
        unreachable!()
    };
    let mut provider = program.modules[0].clone();
    provider.identity = module;
    provider.layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Service {
            ty: operand.clone(),
            binding: Key {
                owner: nominal.declaration.module().clone(),
                symbol: "Task".into(),
                arguments: nominal.arguments.clone(),
            },
            role: ServiceRole::Traced,
        },
    });
    program.modules.push(provider);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    let body = &mut program.functions[0];
    body.signature.params[0] = operand.clone();
    body.refs[0] = SlotType::Value(operand);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "Await operand must be exact Future or Task",
            ..
        })
    );
    let Shape::Service { role, .. } = &mut program.modules[1].layouts[0].shape else {
        unreachable!()
    };
    *role = ServiceRole::Task;
    assert!(check_body(&program, 0).is_ok());

    let body = &mut program.functions[0];
    body.scalars[0] = SlotType::Value(Ty::builtin(I64));
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
    program.functions[0].words[pc as usize] = encode(
        Opcode::Await,
        Operands::Await {
            future: 0,
            result: ResultSlot::Ref(0),
        },
    )
    .unwrap()
    .as_words()[0];
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "Await result does not match awaitable payload",
            ..
        })
    );
}

#[test]
fn await_rejects_a_join_with_partial_or_conflicting_window_writes() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let body = &mut program.functions[0];
    body.signature
        .params
        .extend([Ty::builtin(Bool), Ty::builtin(I32), Ty::builtin(I64)]);
    body.scalars
        .extend([Bool, I32, I64].map(|ty| SlotType::Value(Ty::builtin(ty))));
    body.max_out_scalars = 1;
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 3,
        },
    );
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 1 });
    emit(body, Opcode::Jump, Operands::Jump { offset: 2 });
    let other_edge = emit(body, Opcode::MoveScalar, Operands::Ab { a: 2, b: 2 });
    await_(body, 0, ResultSlot::Unit);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "dirty outgoing window at Await",
            ..
        })
    );

    program.functions[0].words[other_edge as usize] =
        encode(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 2 })
            .unwrap()
            .as_words()[0];
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "dirty outgoing window at Await",
            ..
        })
    );
}

#[test]
fn async_back_edge_requires_a_clean_outgoing_window() {
    for opcode in [Opcode::JumpBack, Opcode::ForLoopI32] {
        let mut program = await_fixture(Ty::builtin(Unit));
        let body = &mut program.functions[0];
        body.signature.params.extend([I32; 2].map(Ty::builtin));
        body.scalars = vec![SlotType::Value(Ty::builtin(I32)); 2];
        body.max_out_refs = 1;
        let await_pc = await_(body, 0, ResultSlot::Unit);
        let target = emit(body, Opcode::MoveRef, Operands::Ab { a: 0, b: 0 });
        let stage = emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 1, b: 0 });
        if opcode == Opcode::ForLoopI32 {
            let pc = with_origin(
                body,
                opcode,
                Operands::ForLoop {
                    index: 0,
                    limit: 1,
                    step: 1,
                    offset: -2,
                },
            );
            body.debug.origins.push(PcOrigin {
                pc: pc + 1,
                origin: Origin::Synthetic,
            });
            with_origin(body, Opcode::ReturnUnit, Operands::None);
        } else {
            with_origin(body, opcode, Operands::Jump { offset: -2 });
        }
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                reason: "dirty outgoing window at back edge",
                ..
            }),
            "{opcode:?}"
        );

        program.functions[0].words[stage as usize] = program.functions[0].words[target as usize];
        let parks = check_body(&program, 0).unwrap().park_liveness;
        assert_eq!(parks.len(), 1);
        assert_eq!(parks[0].pc, await_pc);
        assert_eq!(parks[0].words(0)[0], 1);
    }
}

#[test]
fn await_cfg_requires_an_initialized_operand_and_valid_boundaries() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let body = &mut program.functions[0];
    body.signature.params.push(Ty::builtin(Bool));
    body.scalars.push(SlotType::Value(Ty::builtin(Bool)));
    body.refs.resize(257, body.refs[0].clone());
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 3,
        },
    );
    emit(body, Opcode::MoveRef, Operands::Ab { a: 256, b: 0 });
    let pc = await_(body, 256, ResultSlot::Unit);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    assert_eq!(pc, 3);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "read of uninitialized local",
            ..
        })
    );

    for (offset, expected) in [
        (4, Some("branch target is not an instruction start")),
        (1, None),
    ] {
        program.functions[0].words[0] = encode(
            Opcode::JumpIfTrue,
            Operands::Branch {
                condition: 0,
                offset,
            },
        )
        .unwrap()
        .as_words()[0];
        if let Some(reason) = expected {
            assert_matches!(check(&program), Err(VerifyError::InvalidProduct { reason: actual, .. }) if actual == reason);
        } else {
            let parks = check_body(&program, 0).unwrap().park_liveness;
            assert_eq!(parks.len(), 1);
            assert_eq!((parks[0].ordinal, parks[0].pc), (2, pc));
        }
    }
    program.functions[0].words.pop();
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "function falls through its end",
            ..
        })
    );
}

#[test]
fn park_masks_follow_join_loop_staged_arguments_and_initialized_watches() {
    let mut program = call_fixture();
    let text = Ty::builtin(String);
    let callee = &mut program.functions[1];
    callee.signature.params = vec![text.clone()];
    callee.signature.result = text.clone();
    callee.refs = vec![SlotType::Value(text.clone())];
    callee.scalars.clear();
    callee.words.clear();
    callee.debug.origins.clear();
    with_origin(callee, Opcode::ReturnRef, Operands::A { a: 0 });
    let body = &mut program.functions[0];
    mark_resume(body);
    let refs = [
        future(text.clone()),
        text.clone(),
        text.clone(),
        text.clone(),
        future(Ty::builtin(Unit)),
    ];
    body.signature.params = refs.iter().cloned().chain([Ty::builtin(Bool)]).collect();
    body.signature.result = text.clone();
    body.refs = refs.into_iter().map(SlotType::Value).collect();
    body.refs.resize(65, SlotType::Value(text));
    body.scalars = vec![SlotType::Value(Ty::builtin(Bool))];
    body.max_out_refs = 1;
    body.max_out_scalars = 0;

    emit(body, Opcode::MoveRef, Operands::Ab { a: 64, b: 2 });
    let first = await_(body, 0, ResultSlot::Ref(3));
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    emit(body, Opcode::MoveRef, Operands::Ab { a: 6, b: 3 });
    let loop_await = await_(body, 4, ResultSlot::Unit);
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 65, b: 1 });
    let call = with_origin(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 65,
            scalar_base: 0,
            result: ResultSlot::Ref(2),
            target: 1,
        },
    );
    let after_call = emit(body, Opcode::MoveRef, Operands::Ab { a: 6, b: 2 });
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 2,
        },
    );
    with_origin(body, Opcode::JumpBack, Operands::Jump { offset: -6 });
    let ret = with_origin(body, Opcode::ReturnRef, Operands::A { a: 3 });
    let dead = await_(body, 0, ResultSlot::Ref(3));
    let dead_return = with_origin(body, Opcode::ReturnRef, Operands::A { a: 3 });
    body.debug.locals = [
        ("old_result", 3, first..first + 1),
        ("old_call_result", 2, call..after_call),
        ("also_program_live", 3, after_call..ret),
        ("watched", 64, after_call..ret),
        ("unreachable", 6, dead..dead_return),
    ]
    .into_iter()
    .map(|(name, slot, pcs)| DebugLocal {
        name: name.into(),
        bank: SlotBank::Ref,
        slot,
        pcs,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    })
    .collect();

    body.debug.locals.push(DebugLocal {
        name: "partial".into(),
        bank: SlotBank::Ref,
        slot: 6,
        pcs: loop_await..ret,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    });
    let admit = |draft: &CompactProgram| {
        let mut draft = draft.clone();
        install_futures(&mut draft);
        VerifiedCompactProgram::new(draft, &CancellationToken::default()).unwrap()
    };
    let invalid_watch = admit(&program);
    assert!(!invalid_watch.diagnostics_preserved());
    assert!(invalid_watch.program().functions[0].debug.locals.is_empty());
    assert_eq!(
        invalid_watch.program().functions[0].debug.origins,
        program.functions[0].debug.origins
    );
    program.functions[0].debug.locals.pop();

    let dead_watch = admit(&program);
    assert!(dead_watch.program().functions[0].debug.locals.is_empty());
    program.functions[0].debug.locals.pop();

    // A later body can invalidate watches after the earlier body has saved
    // valid program and watch masks. Only the optional masks are discarded.
    let mut with_late_failure = program.clone();
    let mut late = fixture(&[], &[I32], Unit).functions.remove(0);
    late.identity.declaration = DefinitionId::root(program.modules[0].identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "late_watch", 0)
        .unwrap();
    let pc = with_origin(&mut late, Opcode::ReturnUnit, Operands::None);
    late.debug.locals.push(DebugLocal {
        name: "uninitialized".into(),
        bank: SlotBank::Scalar,
        slot: 0,
        pcs: pc..pc + 1,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    });
    // Keep the failed watch in a later worker group, after the parked body.
    for index in 0..160 {
        let mut padding = late.clone();
        padding.debug.locals.clear();
        padding.identity.declaration = DefinitionId::root(program.modules[0].identity.clone())
            .unwrap()
            .child(DefinitionKind::Function, &format!("padding{index}"), 0)
            .unwrap();
        with_late_failure.functions.push(padding);
    }
    with_late_failure.functions.push(late);
    install_futures(&mut with_late_failure);
    // Both groups fail after decoding. The short second group may finish
    // first, but neither the winning error nor its PC can depend on that.
    let mut invalid = with_late_failure.clone();
    for index in [112, 140] {
        invalid.functions[index].words[0] = encode(Opcode::ReturnScalar, Operands::A { a: 0 })
            .unwrap()
            .as_words()[0];
    }
    let token = CancellationToken::default();
    let first_error = VerifiedCompactProgram::new(invalid.clone(), &token)
        .err()
        .unwrap();
    assert_matches!(
        first_error,
        VerifyError::InvalidProduct {
            site: Site {
                record: Record::Function(112),
                pc: Some(0)
            },
            reason: "return does not match signature",
            ..
        }
    );
    assert_eq!(
        VerifiedCompactProgram::with_jobs(invalid, NonZeroUsize::new(4).unwrap(), &token).err(),
        Some(first_error)
    );
    let late_watch = VerifiedCompactProgram::with_jobs(
        with_late_failure,
        NonZeroUsize::new(4).unwrap(),
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(late_watch.program().functions[0].debug.locals.is_empty());
    assert_eq!(
        late_watch.program().functions[0].debug.origins,
        program.functions[0].debug.origins
    );

    let parks = check_body(&program, 0).unwrap().park_liveness;
    // The staged call argument crosses both awaits. The first awaitable is
    // separately rooted; slot 4 is needed again on the loop back edge.
    // The call writes slot 2 before the next read. Only the pre-call watch
    // needs its old value. Slot 3 is overwritten by the first Await, then live.
    let loop_refs = (1 << 1) | (1 << 3) | (1 << 4);
    let expected = [
        (first, [(1 << 1) | (1 << 4), 0], [(1 << 2) | (1 << 3), 1]),
        (loop_await, [loop_refs, 0], [1 << 2, 1]),
        (dead, [0, 0], [0, 0]),
    ];
    assert_eq!(parks.len(), expected.len());
    for (park, (pc, refs, watches)) in parks.iter().zip(expected) {
        assert_eq!(park.pc, pc);
        assert_eq!(
            [park.words(0)[0], park.words(1)[0]],
            refs,
            "program liveness at {pc}"
        );
        assert_eq!(
            [park.words(0)[1], park.words(1)[1]],
            watches,
            "Watch liveness at {pc}"
        );
    }
    for declined in [invalid_watch, dead_watch, late_watch] {
        let parks = declined.park_liveness(FunctionRef::new(0)).unwrap();
        assert_eq!(parks.len(), expected.len());
        for (park, (pc, refs, _)) in parks.iter().zip(expected) {
            assert_eq!(park.pc, pc);
            assert_eq!(
                [park.words(0)[0], park.words(1)[0]],
                refs,
                "program liveness at {pc}"
            );
            assert!(park.watched.is_none());
        }
    }
}

#[test]
fn local_array_inputs_are_exact_initialized_roots_across_await() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let body = &mut program.functions[0];
    let text = Ty::builtin(String);
    body.signature.params.extend([text.clone(), text.clone()]);
    body.refs.extend([
        SlotType::Value(text.clone()),
        SlotType::Value(text.clone()),
        SlotType::Value(Ty::array(Box::new(text))),
    ]);
    await_(body, 0, ResultSlot::Unit);
    let finish = |body: &mut CompactFunction| {
        with_origin(
            body,
            Opcode::MakeArrayRef,
            Operands::MakeArray {
                dst: 3,
                base: 1,
                count: 2,
            },
        );
        with_origin(body, Opcode::ReturnUnit, Operands::None);
    };

    let mut dirty = program.clone();
    let body = &mut dirty.functions[0];
    body.max_out_refs = 1;
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 4, b: 1 });
    finish(body);
    assert_matches!(
        check(&dirty),
        Err(VerifyError::InvalidProduct {
            reason: "dirty window at local array construction",
            ..
        })
    );

    finish(&mut program.functions[0]);
    let parks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(parks[0].words(0)[0], (1 << 1) | (1 << 2));
    program.functions[0].signature.params.pop();
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "read of uninitialized local",
            ..
        })
    );
    program.functions[0].refs[2] = program.functions[0].refs[0].clone();
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        })
    );
}

#[test]
fn park_mask_distinguishes_resume_watches_from_the_old_await_destination() {
    let text = Ty::builtin(String);
    let flag = Ty::builtin(Bool);
    let mut program = await_fixture(text.clone());
    let body = &mut program.functions[0];
    let inputs = [text.clone(), text, future(Ty::builtin(Unit))];
    body.signature.params.extend(inputs.iter().cloned());
    body.signature.params.push(flag.clone());
    body.refs.extend(inputs.map(SlotType::Value));
    body.scalars.push(SlotType::Value(flag));
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 3,
        },
    );
    let first = await_(body, 3, ResultSlot::Unit);
    let park = await_(body, 0, ResultSlot::Ref(1));
    let resume = with_origin(body, Opcode::ReturnUnit, Operands::None);
    body.debug.locals = [
        ("result", SlotBank::Ref, 1),
        ("unchanged", SlotBank::Ref, 2),
        ("flag", SlotBank::Scalar, 0),
    ]
    .into_iter()
    .map(|(name, bank, slot)| DebugLocal {
        name: name.into(),
        bank,
        slot,
        pcs: resume..resume + 1,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    })
    .collect();

    // The resume join needs slot 2 solely for Watch. Slot 1 will be written by
    // Await, and the scalar watch sharing the packed word isn't a GC root.
    let sealed = check_body(&program, 0).unwrap();
    let masks = sealed.park_liveness;
    // The two awaits share one block. Only the first must keep slot 0.
    let [before, at_result] = &*masks else {
        panic!("expected both awaits");
    };
    assert_eq!((before.pc, at_result.pc), (first, park));
    let ordinal = at_result.ordinal as usize;
    assert_eq!(ordinal, 2);
    let op = &sealed.flow.operands.operations[ordinal];
    assert_eq!(sealed.decoded[ordinal].start_pc, park as usize);
    assert_eq!(op.reads, [Some(Slot::Root(0)), None, None]);
    assert_eq!(op.write, Some(Slot::Root(1)));
    assert_eq!(op.outgoing, Outgoing::Clean);
    assert_eq!(before.words(0)[0], 1);
    assert_eq!(at_result.words(0)[0], 0);
    for site in &masks {
        assert_eq!(site.words(0)[1], 1 << 2);
    }

    program.functions[0].debug.locals.push(DebugLocal {
        name: "old_result".into(),
        bank: SlotBank::Ref,
        slot: 1,
        pcs: park..resume,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    });
    let masks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(masks[1].words(0)[0], 0);
    for site in &masks {
        assert_eq!(site.words(0)[1], (1 << 1) | (1 << 2));
    }
}

#[test]
fn generated_future_requires_exact_cell_and_banked_resume_prefix() {
    let mut program = fixture(&[], &[], Unit);
    let factory = &mut program.functions[0];
    factory.role = BodyRole::Captured;
    let output = Ty::builtin(Unit);
    let cell = SlotType::Cell(Ty::builtin(String));
    let value = SlotType::Value(Ty::builtin(String));
    factory.signature.result = future(output.clone());
    factory.signature.params = vec![Ty::builtin(String)];
    factory.refs = vec![
        cell.clone(),
        value.clone(),
        SlotType::Value(factory.signature.result.clone()),
    ];
    factory.scalars = vec![SlotType::Value(Ty::builtin(I32))];
    factory.max_out_refs = 1;
    factory.max_out_scalars = 1;
    emit(factory, Opcode::CaptureRef, Operands::A { a: 0 });
    emit(factory, Opcode::CaptureScalar, Operands::A { a: 0 });
    let stage = emit(factory, Opcode::MoveToOutRef, Operands::Ab { a: 3, b: 0 });
    emit(
        factory,
        Opcode::MoveToOutScalar,
        Operands::Ab { a: 1, b: 0 },
    );
    with_origin(
        factory,
        Opcode::MakeFuture,
        Operands::MakeFuture {
            ref_base: 3,
            scalar_base: 1,
            dst: 2,
            target: 1,
        },
    );
    with_origin(factory, Opcode::ReturnRef, Operands::A { a: 2 });

    let mut body = factory.clone();
    mark_resume(&mut body);
    body.signature.params.clear();
    body.signature.result = output;
    body.words.truncate(2);
    body.debug.origins.clear();
    with_origin(&mut body, Opcode::ReturnUnit, Operands::None);
    program.functions.push(body);
    assert!(check(&program).is_ok());
    assert!(check_body(&program, 1).is_ok());

    // A String in the same bank is not a Cell<String> input to the block.
    let mut value_capture = program.clone();
    value_capture.functions[0].words[stage as usize] =
        encode(Opcode::MoveToOutRef, Operands::Ab { a: 3, b: 1 })
            .unwrap()
            .as_words()[0];
    assert_matches!(
        check(&value_capture),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped Future input",
            ..
        })
    );

    // The constructor uses the target's own banked prefix, including interleaving.
    program.functions[1].words.swap(0, 1);
    check(&program).unwrap();
}

#[test]
fn make_future_checks_resume_target_and_consumes_both_capture_windows() {
    let mut program = fixture(&[I32, I64], &[], Unit);
    let unit_future = future(Ty::builtin(Unit));
    let factory = &mut program.functions[0];
    factory.signature.params.push(Ty::builtin(String));
    factory.signature.result = unit_future.clone();
    factory.refs = vec![
        SlotType::Value(Ty::builtin(String)),
        SlotType::Value(unit_future),
    ];
    factory.max_out_refs = 1;
    factory.max_out_scalars = 1;
    let mut resume = factory.clone();
    mark_resume(&mut resume);
    resume.signature.params = vec![Ty::builtin(I32), Ty::builtin(String)];
    resume.signature.result = Ty::builtin(Unit);
    with_origin(&mut resume, Opcode::ReturnUnit, Operands::None);

    emit(factory, Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
    let scalar_capture = emit(
        factory,
        Opcode::MoveToOutScalar,
        Operands::Ab { a: 2, b: 0 },
    );
    let make = Operands::MakeFuture {
        ref_base: 2,
        scalar_base: 2,
        dst: 1,
        target: 1,
    };
    with_origin(factory, Opcode::MakeFuture, make);
    with_origin(factory, Opcode::ReturnRef, Operands::A { a: 1 });
    program.functions.push(resume);
    let sealed = check_body(&program, 0).unwrap();
    // The resume body takes the scalar first, even though its creator
    // moves the reference first and the verifier numbers roots first.
    let operands = &sealed.flow.operands;
    let Outgoing::Consume { id, .. } = operands.operations[2].outgoing else {
        panic!("expected capture inputs");
    };
    assert_eq!(
        operands.window(id).1.collect::<Vec<_>>(),
        [Slot::Scalar(0), Slot::Root(0)]
    );

    // The same signature may consume a different slice of both windows.
    let mut shifted = program.clone();
    let factory = &mut shifted.functions[0];
    factory.max_out_refs = 2;
    factory.max_out_scalars = 3;
    factory.words.pop();
    factory.debug.origins.pop();
    emit(factory, Opcode::MoveToOutRef, Operands::Ab { a: 3, b: 0 });
    emit(
        factory,
        Opcode::MoveToOutScalar,
        Operands::Ab { a: 4, b: 0 },
    );
    with_origin(
        factory,
        Opcode::MakeFuture,
        Operands::MakeFuture {
            ref_base: 3,
            scalar_base: 4,
            dst: 1,
            target: 1,
        },
    );
    with_origin(factory, Opcode::ReturnRef, Operands::A { a: 1 });
    let sealed = check_body(&shifted, 0).unwrap();
    let operands = &sealed.flow.operands;
    let Outgoing::Consume { id, .. } = operands.operations[5].outgoing else {
        panic!("expected shifted capture inputs");
    };
    assert_eq!(
        operands.window(id).1.collect::<Vec<_>>(),
        [Slot::Scalar(2), Slot::Root(1)]
    );
    assert_eq!(operands.staging_sources(id).collect::<Vec<_>>(), [(1, 0)]);

    let mut wrong_role = program.clone();
    wrong_role.functions[1].role = BodyRole::Ordinary;
    assert_matches!(
        check(&wrong_role),
        Err(VerifyError::InvalidProduct {
            reason: "MakeFuture target must be a local resume body",
            ..
        })
    );

    let mut wrong_result = program.clone();
    wrong_result.functions[0].refs[1] = SlotType::Value(future(Ty::builtin(I32)));
    assert_matches!(
        check(&wrong_result),
        Err(VerifyError::InvalidProduct {
            reason: "MakeFuture destination must be exact Future of body result",
            ..
        })
    );

    let mut wrong_capture = program.clone();
    wrong_capture.functions[0].words[scalar_capture as usize] =
        encode(Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 1 })
            .unwrap()
            .as_words()[0];
    assert_matches!(
        check(&wrong_capture),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped Future input",
            ..
        })
    );

    let factory = &mut program.functions[0];
    factory.words.pop();
    factory.debug.origins.pop();
    with_origin(factory, Opcode::MakeFuture, make);
    with_origin(factory, Opcode::ReturnRef, Operands::A { a: 1 });
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped Future input",
            ..
        })
    );
}

#[test]
fn cyclic_suspension_words_match_dense_demand_and_interval_membership() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let body = &mut program.functions[0];
    body.signature.params.push(Ty::builtin(Bool));
    body.scalars.push(SlotType::Value(Ty::builtin(Bool)));
    body.refs.resize(67, body.refs[0].clone());
    for a in [1, 2, 63, 64, 65, 66] {
        emit(body, Opcode::MoveRef, Operands::Ab { a, b: 0 });
    }

    // A loop without an exit. Each round awaits a local then overwrites
    // another local. All PCs in the loop are one-word instruction starts.
    let rounds = [
        (1, 64, 2),
        (64, 2, 63),
        (65, 64, 0),
        (0, 1, 63),
        (66, 65, 1),
        (2, 66, 0),
    ];
    let start = body.words.len() as u32;
    for (pending, a, b) in rounds {
        await_(body, pending, ResultSlot::Unit);
        emit(body, Opcode::MoveRef, Operands::Ab { a, b });
    }
    let end = body.words.len() as u32;
    with_origin(
        body,
        Opcode::JumpBack,
        Operands::Jump {
            offset: -i64::from(end - start),
        },
    );
    for (slot, range) in [
        (64, 0..4),
        (64, 2..6),
        (64, 6..8),
        (65, 9..10),
        (63, 11..12),
    ] {
        body.debug.locals.push(DebugLocal {
            name: format!("r{slot}"),
            bank: SlotBank::Ref,
            slot,
            pcs: start + range.start..start + range.end,
            kind: LocalKind::Local,
            mutable: false,
            depth: 1,
        });
    }
    body.debug.locals.push(DebugLocal {
        name: "condition".into(),
        bank: SlotBank::Scalar,
        slot: 0,
        pcs: start..end,
        kind: LocalKind::Local,
        mutable: false,
        depth: 1,
    });
    let visible = |pc| {
        body.debug
            .locals
            .iter()
            .filter(|local| local.bank == SlotBank::Ref && local.pcs.contains(&pc))
            .fold(0u128, |bits, local| bits | (1u128 << local.slot))
    };

    // Independent dense fixed point over both complete banks. Test every
    // site, including pre-write visibility and the scalar in the last word.
    let mut expected = vec![[0u128; 2]; rounds.len()];
    let mut live = 0u128;
    let mut debug = 0u128;
    loop {
        let seed = (live, debug);
        for (i, (pending, dst, src)) in rounds.into_iter().enumerate().rev() {
            let pc = start + 2 * i as u32;
            let keep = !(1u128 << dst);
            live = (live & keep) | (1u128 << src);
            debug = (debug & keep) | visible(pc + 1) | visible(pc);
            expected[i] = [live, debug & !live];
            live |= 1u128 << pending;
        }
        if seed == (live, debug) {
            break;
        }
    }
    let parks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(parks.len(), expected.len());
    for (park, expected) in parks.iter().zip(expected) {
        assert_eq!(park.words(0), expected.map(|bits| bits as u64));
        assert_eq!(park.words(1), expected.map(|bits| (bits >> 64) as u64));
    }
}
