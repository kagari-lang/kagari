use super::{call_fixture, check, check_body, emit, fixture, with_origin};
use crate::{
    program::ModuleRef,
    program::{CompactFunction, CompactProgram, DebugLocal, Origin, PcOrigin},
    verify::{
        VerifyError,
        operands::{Outgoing, Slot},
    },
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::{TypeDef, TypeDefKind, native::NativeStorageLayout},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, PublicItem, named::NamedContract,
    },
};
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType::{Bool, I32, I64, Never, String, Unit},
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

fn future(payload: Ty) -> Ty {
    Ty::native_object(NominalTy {
        declaration: future_declaration(),
        arguments: vec![payload],
        associated_types: Default::default(),
    })
}

fn resume_identity(factory: ConcreteFunctionIdentity) -> ConcreteFunctionIdentity {
    ConcreteFunctionIdentity {
        declaration: factory.declaration.parent().unwrap().clone(),
        generated: Some(
            GeneratedEntry::AsyncResume {
                factory: factory.into(),
            }
            .into(),
        ),
        arguments: vec![],
    }
}

fn mark_resume(body: &mut CompactFunction) {
    body.identity = resume_identity(body.identity.clone());
    body.is_async = true;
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
fn never_await_requires_no_destination_and_a_trap_continuation() {
    let check_await = |result, continuation, expected| {
        let mut program = await_fixture(Ty::builtin(Never));
        let body = &mut program.functions[0];
        body.scalars.push(SlotType::Value(Ty::builtin(I32)));
        await_(body, 0, result);
        with_origin(body, continuation, Operands::None);
        assert_eq!(check(&program).map(|_| ()), expected);
    };
    check_await(ResultSlot::Unit, Opcode::Trap, Ok(()));
    check_await(
        ResultSlot::Unit,
        Opcode::ReturnUnit,
        Err(VerifyError::InvalidProduct(
            "Never operation lacks its trap continuation",
        )),
    );
    check_await(
        ResultSlot::Scalar(0),
        Opcode::Trap,
        Err(VerifyError::InvalidProduct(
            "Never operation has a destination",
        )),
    );
}

#[test]
fn await_requires_exact_resume_identity_and_result_bank() {
    let mut program = await_fixture(Ty::builtin(I32));
    let body = &mut program.functions[0];
    body.scalars = vec![SlotType::Value(Ty::builtin(I32))];
    let pc = await_(body, 0, ResultSlot::Scalar(0));
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    let parks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(parks.len(), 1);
    assert_eq!(parks[0].pc, pc);
    assert_eq!(parks[0].ref_mask(), &[0]);

    let mut named = program.clone();
    let body = &mut named.functions[0];
    body.identity.generated = None;
    assert_eq!(
        check(&named),
        Err(VerifyError::InvalidProduct(
            "compact suspension role must match Future body identity"
        ))
    );
    named.functions[0].is_async = false;
    assert_eq!(
        check(&named),
        Err(VerifyError::InvalidProduct("Await outside a Future body"))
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
    let mut task_storage = TypeDef {
        name: "Task".into(),
        kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
        generic_params: vec![GenericParam {
            owner: (&nominal.declaration).into(),
            position: 0,
        }],
        bounds: vec![],
        variants: vec![],
        fields: vec![],
    };
    provider
        .contract
        .public_items
        .push(PublicItem::Type(task_storage.clone()));
    program.modules.push(provider);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    let body = &mut program.functions[0];
    body.signature.params[0] = operand.clone();
    body.refs[0] = SlotType::Value(operand);
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "Await operand must be exact Future or Task"
        ))
    );
    task_storage.kind = TypeDefKind::NativeStorage(NativeStorageLayout::Task);
    program.modules[1].contract.public_items[0] = PublicItem::Type(task_storage);
    assert!(check_body(&program, 0).is_ok());

    let mut other = program.clone();
    let body = &mut other.functions[0];
    let fake = task(body.identity.module().clone());
    body.signature.params[0] = fake.clone();
    body.refs[0] = SlotType::Value(fake);
    assert_eq!(
        check(&other),
        Err(VerifyError::InvalidProduct(
            "Await operand must be exact Future or Task"
        ))
    );

    let body = &mut program.functions[0];
    body.scalars[0] = SlotType::Value(Ty::builtin(I64));
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "Await result does not match awaitable payload"
        ))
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "dirty outgoing window at Await"
        ))
    );

    program.functions[0].words[other_edge as usize] =
        encode(Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 2 })
            .unwrap()
            .as_words()[0];
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "dirty outgoing window at Await"
        ))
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
        assert_eq!(
            check(&program),
            Err(VerifyError::InvalidProduct(
                "dirty outgoing window at back edge"
            )),
            "{opcode:?}"
        );

        program.functions[0].words[stage as usize] = program.functions[0].words[target as usize];
        let parks = check_body(&program, 0).unwrap().park_liveness;
        assert_eq!(parks.len(), 1);
        assert_eq!(parks[0].pc, await_pc);
        assert_eq!(parks[0].ref_mask(), &[1]);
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
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("read of uninitialized local"))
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
            assert_eq!(check(&program), Err(VerifyError::InvalidProduct(reason)));
        } else {
            let parks = check_body(&program, 0).unwrap().park_liveness;
            assert_eq!(parks.len(), 1);
            assert_eq!((parks[0].ordinal, parks[0].pc), (2, pc));
        }
    }
    program.functions[0].words.pop();
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "function falls through its end"
        ))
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
    let NamedContract::Function(declaration) =
        &mut program.modules[0].contract.named_declarations[0].contract
    else {
        panic!("call fixture declaration");
    };
    declaration.signature.params[0].ty = text.clone();
    declaration.signature.return_type = text.clone();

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
    })
    .collect();

    body.debug.locals.push(DebugLocal {
        name: "partial".into(),
        bank: SlotBank::Ref,
        slot: 6,
        pcs: loop_await..ret,
    });
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("watch of uninitialized local"))
    );
    program.functions[0].debug.locals.pop();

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
        assert_eq!(park.ref_mask(), &refs, "program liveness at {pc}");
        assert_eq!(park.watch_mask(), &watches, "Watch liveness at {pc}");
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
    assert_eq!(
        check(&dirty),
        Err(VerifyError::InvalidProduct(
            "dirty window at local array construction"
        ))
    );

    finish(&mut program.functions[0]);
    let parks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(parks[0].ref_mask(), &[(1 << 1) | (1 << 2)]);
    program.functions[0].signature.params.pop();
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("read of uninitialized local"))
    );
    program.functions[0].refs[2] = program.functions[0].refs[0].clone();
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct("local operand exact type"))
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
    assert_eq!(before.ref_mask(), &[1]);
    assert_eq!(at_result.ref_mask(), &[0]);
    for site in &masks {
        assert_eq!(site.watch_mask(), &[1 << 2]);
    }

    program.functions[0].debug.locals.push(DebugLocal {
        name: "old_result".into(),
        bank: SlotBank::Ref,
        slot: 1,
        pcs: park..resume,
    });
    let masks = check_body(&program, 0).unwrap().park_liveness;
    assert_eq!(masks[1].ref_mask(), &[0]);
    for site in &masks {
        assert_eq!(site.watch_mask(), &[(1 << 1) | (1 << 2)]);
    }
}

#[test]
fn generated_future_requires_exact_cell_and_resume_prefix_order() {
    let mut program = fixture(&[], &[], Unit);
    let factory = &mut program.functions[0];
    let owner = factory.identity.clone();
    factory.identity.declaration = owner.declaration.parent().unwrap().clone();
    factory.identity.generated = Some(
        GeneratedEntry::Closure {
            owner: owner.into(),
            site: 0,
            kind: ClosureKind::AsyncFactory,
        }
        .into(),
    );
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
    body.identity.generated = Some(
        GeneratedEntry::Closure {
            owner: factory.identity.clone().into(),
            site: 1,
            kind: ClosureKind::AsyncBlock,
        }
        .into(),
    );
    body.is_async = true;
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
    assert_eq!(
        check(&value_capture),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped Future input"
        ))
    );

    // Reordering captures across banks does not change window coordinates, but
    // a closure resume must still have the same lexical order as its factory.
    let factory = &program.functions[0];
    let mut resume = program.functions[1].clone();
    resume.identity.generated = Some(
        GeneratedEntry::AsyncResume {
            factory: factory.identity.clone().into(),
        }
        .into(),
    );
    resume.words.swap(0, 1);
    program.functions[1] = resume;
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "MakeFuture resume capture prefix differs from its factory"
        ))
    );
}

#[test]
fn make_future_checks_exact_creator_and_consumes_both_capture_windows() {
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
    assert_eq!(operands.window(id).1, [Slot::Scalar(0), Slot::Root(0)]);

    let mut other_creator = program.clone();
    other_creator.functions[0]
        .identity
        .arguments
        .push(Ty::builtin(I32));
    assert_eq!(
        check(&other_creator),
        Err(VerifyError::InvalidProduct(
            "MakeFuture target is not this creator's Future body"
        ))
    );

    let mut wrong_result = program.clone();
    wrong_result.functions[0].refs[1] = SlotType::Value(future(Ty::builtin(I32)));
    assert_eq!(
        check(&wrong_result),
        Err(VerifyError::InvalidProduct(
            "MakeFuture destination must be exact Future of body result"
        ))
    );

    let mut wrong_capture = program.clone();
    wrong_capture.functions[0].words[scalar_capture as usize] =
        encode(Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 1 })
            .unwrap()
            .as_words()[0];
    assert_eq!(
        check(&wrong_capture),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped Future input"
        ))
    );

    let factory = &mut program.functions[0];
    factory.words.pop();
    factory.debug.origins.pop();
    with_origin(factory, Opcode::MakeFuture, make);
    with_origin(factory, Opcode::ReturnRef, Operands::A { a: 1 });
    assert_eq!(
        check(&program),
        Err(VerifyError::InvalidProduct(
            "uninitialized or mistyped Future input"
        ))
    );
}
