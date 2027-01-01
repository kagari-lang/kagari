use crate::code::tests::patch;
use std::sync::Arc;

use kagari_bytecode::program::{ConstantOperand, DebugLocal, LocalKind, TypedConstant};

use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, exec_types::ConcreteFunctionIdentity};

use crate::{
    heap::{GcError, arrays::ArrayInit},
    vm::{FaultOrigin, GcSlot, poll_heap},
};

use super::{
    Argument, BuiltinType, CancellationToken, CompactProgram, Fault, FunctionRef, Opcode, Operands,
    OptLevel, Published, ResultSlot, RuntimeLimits, SharedProgram, SlotBank, SlotType, Ty,
    TypedRoot, Value, VerifiedCompactProgram, Vm, add_body, assert_idle, compile,
    compile_with_level, emit, empty_product, function, interpolation::root_string, parameter,
    verify, wire_draft,
};

const ARRAYS: &str = include_str!("../../../tests/fixtures/compact-kernel-arrays.kgr");

fn identity(product: &VerifiedCompactProgram, name: &str) -> ConcreteFunctionIdentity {
    product
        .program()
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some(name))
        .unwrap()
        .identity
        .clone()
}

fn rooted(value: Value) -> TypedRoot {
    let Value::Ref(value) = value else {
        panic!("expected managed result")
    };
    value
}

fn text<'a>(vm: &'a Vm, value: &TypedRoot) -> &'a str {
    assert_eq!(value.ty, Ty::builtin(BuiltinType::String));
    let slot = vm.heap.root_slot(&value.root).unwrap();
    // SAFETY: VM root resolution and the active lineage lease prove liveness.
    unsafe { vm.heap.string(slot) }.unwrap()
}

#[test]
fn compiled_arrays_share_mutation_and_failed_stores_leave_aliases_unchanged() {
    let cancel = CancellationToken::default();
    let product = compile(ARRAYS);
    let functions = [
        "make_numbers",
        "set_number",
        "read_number",
        "make_labels",
        "set_consecutive",
    ]
    .map(|name| identity(&product, name));
    let image = Published::link(product, &cancel).unwrap();
    let [make, set, read, labels, consecutive] =
        functions.map(|identity| image.bind_named(&identity).unwrap());
    let entry = image.revision.entry().unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(17)
    ));
    let array = rooted(vm.run_named(&make, &[], &cancel).unwrap());
    assert!(matches!(
        vm.run_named(
            &set,
            &[
                Argument::Ref(&array),
                Argument::Scalar(1),
                Argument::Scalar(12)
            ],
            &cancel
        )
        .unwrap(),
        Value::Unit
    ));

    // Truncating the index before checking it would overwrite the live alias at 1.
    for bad in [2, (-1i64) as u64, (1 << 32) + 1] {
        let Err(error) = vm.run_named(
            &set,
            &[
                Argument::Ref(&array),
                Argument::Scalar(bad),
                Argument::Scalar(99),
            ],
            &cancel,
        ) else {
            panic!("out-of-bounds store committed");
        };
        assert!(matches!(error.fault, Fault::ArrayIndexOutOfBounds));
        assert!(error.location.unwrap().origin.is_some());
    }
    for bad in [1 << 32, u64::MAX] {
        let result = vm.run_named(
            &read,
            &[Argument::Ref(&array), Argument::Scalar(bad)],
            &cancel,
        );
        assert!(
            matches!(result, Err(error) if matches!(error.fault, Fault::ArrayIndexOutOfBounds))
        );
    }
    let max = i32::MAX as u64;
    let Err(error) = vm.run_named(
        &consecutive,
        &[Argument::Ref(&array), Argument::Scalar(max)],
        &cancel,
    ) else {
        panic!("overflow after the first store must trap");
    };
    assert!(matches!(error.fault, Fault::Overflow));
    for (index, expected) in [(0, max), (1, 12)] {
        let value = vm
            .run_named(
                &read,
                &[Argument::Ref(&array), Argument::Scalar(index)],
                &cancel,
            )
            .unwrap();
        assert!(matches!(value, Value::Scalar(bits) if bits == expected));
    }
    let labels = rooted(vm.run_named(&labels, &[], &cancel).unwrap());
    assert!(
        matches!(vm.run_named(&read, &[Argument::Ref(&labels), Argument::Scalar(0)], &cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn empty_product_reads_keep_faults_and_materialize_only_observable_results() {
    let cancel = CancellationToken::default();
    let product = compile_with_level(
        "empty-product-array.kgr",
        include_str!("../../../tests/fixtures/empty-product-array.kgr"),
        OptLevel::Release,
    );
    let [make, discard, read] = ["make", "discard", "read"].map(|name| function(&product, name).0);
    let get = *product
        .instructions(discard)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ArrayGetRef)
        .unwrap();
    let Operands::Abc { c, .. } = get.operands else {
        unreachable!()
    };
    // Keep the executable identical: only Watch needs the otherwise dead result.
    let mut watched = product.program().clone();
    let body = &mut watched.functions[discard.index()];
    body.debug.locals.push(DebugLocal {
        name: "unused".into(),
        bank: SlotBank::Ref,
        slot: c as u16,
        pcs: get.next_pc as u32..body.words.len() as u32,
        kind: LocalKind::Local,
        mutable: false,
        depth: 0,
    });
    let watched = verify(watched);
    assert_eq!(
        watched.program().functions[discard.index()]
            .debug
            .locals
            .len(),
        1
    );
    let install = |product| {
        let image = Published::link(product, &cancel).unwrap().revision;
        let mut vm = Vm::dedicated(image, RuntimeLimits::default());
        let items = rooted(vm.run(make, &[], &cancel).unwrap());
        (vm, items)
    };
    let (mut vm, items) = install(product);
    let args = |index| [Argument::Ref(&items), Argument::Scalar(index)];
    let before = vm.heap.live_bytes();
    for index in [128, u64::MAX] {
        let Err(error) = vm.run(discard, &args(index), &cancel) else {
            panic!("out-of-bounds read succeeded")
        };
        assert!(matches!(error.fault, Fault::ArrayIndexOutOfBounds));
        assert_eq!(error.location.unwrap().pc, get.start_pc);
        assert_idle(vm.dedicated.as_deref().unwrap());
    }
    assert!(matches!(
        vm.run(discard, &args(127), &cancel),
        Ok(Value::Scalar(42))
    ));
    assert_eq!(vm.heap.live_bytes(), before);
    let value = rooted(vm.run(read, &args(0), &cancel).unwrap());
    let wrapper = vm.heap.live_bytes() - before;
    assert!(wrapper > 0);
    let slot = vm.heap.root_slot(value.root()).unwrap();
    // SAFETY: the live read returned a registered, complete Empty value.
    assert!(unsafe { vm.heap.scalars(slot) }.unwrap().is_empty());

    let (mut vm, items) = install(watched);
    let before = vm.heap.live_bytes();
    let args = [Argument::Ref(&items), Argument::Scalar(127)];
    assert!(matches!(
        vm.run(discard, &args, &cancel),
        Ok(Value::Scalar(42))
    ));
    assert_eq!(vm.heap.live_bytes() - before, wrapper);
}

#[test]
fn escaped_literal_survives_publication_and_gc_without_retaining_its_image() {
    let cancel = CancellationToken::default();
    let product = verify(literal_array("old 🦀"));
    let functions = ["make_words", "read_word", "set_word"].map(|name| identity(&product, name));
    let first = Published::link(product, &cancel).unwrap();
    let [make, read, set] = functions.map(|identity| first.bind_named(&identity).unwrap());
    let old_image = Arc::downgrade(&first.revision);
    let shared = Arc::new(SharedProgram::new(first.clone()));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut peer = Vm::actor(shared.clone(), RuntimeLimits::default());
    let old_array = rooted(actor.run_named(&make, &[], &cancel).unwrap());
    let draft = patch::bodies(&first, wire_draft(literal_array("new κ")));
    let next = patch::prepare(&first, &draft, &cancel).unwrap();
    shared.publish(next).unwrap();
    drop(first);
    let array = rooted(actor.run_named(&make, &[], &cancel).unwrap());
    assert!(old_image.upgrade().is_some());
    // The other actor still holds the old publication while this one sweeps.
    // SAFETY: the actor is idle and both arrays have explicit roots.
    unsafe { actor.heap.collect(&[]) }.unwrap();
    let adopted = rooted(peer.run_named(&make, &[], &cancel).unwrap());
    assert!(actor.heap.root_slot(&adopted.root).is_err());
    assert!(old_image.upgrade().is_none());
    // SAFETY: execution is idle; the two arrays are protected by explicit roots.
    unsafe { actor.heap.collect(&[]) }.unwrap();
    let read_at = |vm: &mut Vm, array: &TypedRoot, index| {
        rooted(
            vm.run_named(
                &read,
                &[Argument::Ref(array), Argument::Scalar(index)],
                &cancel,
            )
            .unwrap(),
        )
    };
    let escaped = read_at(&mut actor, &old_array, 1);
    let fresh = read_at(&mut actor, &array, 1);
    assert_eq!(text(&actor, &escaped), "old 🦀");
    assert_eq!(text(&actor, &fresh), "new κ");
    let old_first = read_at(&mut actor, &old_array, 0);
    let new_first = read_at(&mut actor, &array, 0);
    assert_eq!(
        actor.heap.root_slot(&old_first.root).unwrap(),
        actor.heap.root_slot(&new_first.root).unwrap()
    );
    actor
        .run_named(
            &set,
            &[
                Argument::Ref(&array),
                Argument::Scalar(0),
                Argument::Ref(&escaped),
            ],
            &cancel,
        )
        .unwrap();
    assert!(actor.view.revision.code.literals.contains("sibling old 🦀"));
    drop(escaped);
    drop(old_array);
    // SAFETY: the surviving array now maintains its edge to the old literal.
    unsafe { actor.heap.collect(&[]) }.unwrap();
    let stored = read_at(&mut actor, &array, 0);
    assert_eq!(text(&actor, &stored), "old 🦀");

    assert!(actor.view.revision.code.literals.contains("old 🦀"));
    assert!(!actor.view.revision.code.literals.contains("sibling old 🦀"));
    drop((stored, array));
    // SAFETY: no active frames. Dropping the final object and handle
    // removes the last edges to the retired literal on this sweep.
    unsafe { actor.heap.collect(&[]) }.unwrap();
    assert!(!actor.view.revision.code.literals.contains("old 🦀"));
    assert!(actor.view.revision.code.literals.contains("new κ"));

    let independent = Published::link(verify(literal_array("new κ")), &cancel).unwrap();
    let mut foreign = Vm::dedicated(independent.revision, RuntimeLimits::default());
    assert!(
        matches!(foreign.run_named(&make, &[], &cancel), Err(error) if matches!(error.fault, Fault::InvalidHandle))
    );
}

#[test]
fn literal_attachment_is_lazy_and_reused_only_until_frame_transfer() {
    let mut program = empty_product("literal-attachment");
    let string = Ty::builtin(BuiltinType::String);
    program.modules[0].constants = ["", "caller", "x", "child"].map(string_constant).into();
    let child = add_body(&mut program, "child", string.clone());
    let caller = add_body(&mut program, "caller", string.clone());
    for (id, ordinary) in [(child, 3), (caller, 1)] {
        let body = &mut program.functions[id];
        body.refs.push(SlotType::Value(string.clone()));
        for index in [0, ordinary, 2, ordinary] {
            emit(
                body,
                if index == ordinary {
                    Opcode::LoadStringWide
                } else {
                    Opcode::LoadString
                },
                Operands::Index { reg: 0, index },
            );
        }
        if id == caller {
            emit(
                body,
                Opcode::CallDirect,
                Operands::CallDirect {
                    ref_base: 0,
                    scalar_base: 0,
                    result: ResultSlot::Ref(0),
                    target: child as u32,
                },
            );
            emit(
                body,
                Opcode::LoadString,
                Operands::Index { reg: 0, index: 1 },
            );
        }
        emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    }

    let cancel = CancellationToken::default();
    let image = Published::link(verify(program), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let entry = FunctionRef::new(caller);
    vm.heap.fail_literal_attachment = true;
    let error = vm.run(entry, &[], &cancel).err().unwrap();
    assert!(matches!(
        error.fault,
        Fault::Heap(GcError::AllocationFailure)
    ));
    assert_eq!(error.location.unwrap().pc, 1);
    assert_idle(vm.dedicated.as_deref().unwrap());

    let checks = |id| {
        image
            .revision
            .function(FunctionRef::new(id))
            .unwrap()
            .literal_lease_checks()
    };
    assert_eq!([checks(caller), checks(child)], [1, 0]);
    let result = rooted(vm.run(entry, &[], &cancel).unwrap());
    assert_eq!(text(&vm, &result), "caller");
    // One check per selection, including the caller resumed after the child.
    assert_eq!([checks(caller), checks(child)], [3, 1]);
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn literal_only_edits_release_retired_backing_without_a_script_allocation() {
    let cancel = CancellationToken::default();
    let draft = |text: &str| {
        let mut program = empty_product("literal-pressure");
        let string = Ty::builtin(BuiltinType::String);
        program.modules[0].constants.push(string_constant(text));
        let id = add_body(&mut program, "read", string.clone());
        let body = &mut program.functions[id];
        body.refs.push(SlotType::Value(string));
        body.scalars
            .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 42 });
        emit(
            body,
            if text.len() <= 1 || text == "unused" {
                Opcode::LoadStringWide
            } else {
                Opcode::LoadString
            },
            Operands::Index { reg: 0, index: 0 },
        );
        emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
        program
    };
    let product = verify(draft("held"));
    let id = identity(&product, "read");
    let first = Published::link(product, &cancel).unwrap();
    let read = first.bind_named(&id).unwrap();
    let shared = Arc::new(SharedProgram::new(first));
    let mut actor = Vm::actor(
        shared.clone(),
        RuntimeLimits {
            max_heap_bytes: 0,
            ..Default::default()
        },
    );
    let fail = |actor: &mut Vm| {
        actor.heap.fail_literal_attachment = true;
        let error = actor.run_named(&read, &[], &cancel).err().unwrap();
        assert!(matches!(
            error.fault,
            Fault::Heap(GcError::AllocationFailure)
        ));
        assert_eq!(error.location.unwrap().pc, 1);
    };
    fail(&mut actor);
    let held = rooted(actor.run_named(&read, &[], &cancel).unwrap());
    // Literal growth has its own allowance, independent of young heap pacing.
    let pressure = "p".repeat(2 * 1024 * 1024);
    for value in [
        "unused",
        "",
        "\0",
        "\x7f",
        "κ",
        pressure.as_str(),
        "current",
    ] {
        let base = shared.committed();
        let change = patch::bodies(&base, wire_draft(draft(value)));
        shared
            .publish(patch::prepare(&base, &change, &cancel).unwrap())
            .unwrap();
        if value == "unused" {
            fail(&mut actor);
        }
        let current = rooted(actor.run_named(&read, &[], &cancel).unwrap());
        assert_eq!(text(&actor, &current), value);
        if value == pressure {
            assert!(actor.heap.literal_collection_due());
        }
        assert_eq!(
            actor.view.revision.code.literals.contains(value),
            value.len() > 1
        );
    }
    assert_eq!(text(&actor, &held), "held");
    assert!(!actor.view.revision.code.literals.contains("unused"));
}

fn literal_array(other: &str) -> CompactProgram {
    let mut program = empty_product("literal-reload");
    let string = Ty::builtin(BuiltinType::String);
    let array = Ty::array(Box::new(string.clone()));
    let index = Ty::builtin(BuiltinType::U32);
    let sibling = format!("sibling {other}");
    program.modules[0].constants = ["first", other, &sibling]
        .into_iter()
        .map(string_constant)
        .collect();

    let make = add_body(&mut program, "make_words", array.clone());
    let body = &mut program.functions[make];
    body.refs = [array.clone(), string.clone()]
        .into_iter()
        .map(SlotType::Value)
        .collect();
    body.max_out_refs = 3;
    for position in 0..3 {
        emit(
            body,
            Opcode::LoadString,
            Operands::Index {
                reg: 1,
                index: position,
            },
        );
        emit(
            body,
            Opcode::MoveToOutRef,
            Operands::Ab {
                a: 2 + position,
                b: 1,
            },
        );
    }
    emit(
        body,
        Opcode::MakeArrayRef,
        Operands::MakeArray {
            dst: 0,
            base: 2,
            count: 3,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let read = add_body(&mut program, "read_word", string.clone());
    parameter(&mut program, read, &array);
    parameter(&mut program, read, &index);
    let body = &mut program.functions[read];
    body.refs.push(SlotType::Value(string.clone()));
    emit(
        body,
        Opcode::ArrayGetRef,
        Operands::Abc { a: 0, b: 0, c: 1 },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 1 });

    let set = add_body(&mut program, "set_word", Ty::builtin(BuiltinType::Unit));
    parameter(&mut program, set, &array);
    parameter(&mut program, set, &index);
    parameter(&mut program, set, &string);
    let body = &mut program.functions[set];
    emit(
        body,
        Opcode::ArraySetRef,
        Operands::Abc { a: 0, b: 0, c: 1 },
    );
    emit(body, Opcode::ReturnUnit, Operands::None);
    program
}

fn string_constant(text: &str) -> TypedConstant {
    TypedConstant {
        ty: BuiltinType::String,
        value: ConstantOperand::Str(text.into()),
    }
}

#[test]
fn register_equality_preserves_polarity_fault_position_and_destination() {
    let mut product = empty_product("register-equality");
    let string = Ty::builtin(BuiltinType::String);
    let array = Ty::array(Box::new(string.clone()));
    let boolean = Ty::builtin(BuiltinType::Bool);
    let ops = [
        ("same", Opcode::IdentityEq, &array),
        ("different", Opcode::IdentityNotEq, &array),
        ("equal", Opcode::StringEq, &string),
        ("unequal", Opcode::StringNotEq, &string),
    ];
    let [same, different, equal, unequal] = ops.map(|(name, op, ty)| {
        let index = add_body(&mut product, name, boolean.clone());
        parameter(&mut product, index, ty);
        parameter(&mut product, index, ty);
        let body = &mut product.functions[index];
        body.refs.push(SlotType::Value(ty.clone()));
        body.scalars.push(SlotType::Value(boolean.clone()));
        emit(body, Opcode::MoveRef, Operands::Ab { a: 2, b: 0 });
        emit(body, op, Operands::Abc { a: 0, b: 2, c: 1 });
        emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
        FunctionRef::new(index)
    });
    let make = add_body(&mut product, "empty", array.clone());
    let body = &mut product.functions[make];
    body.refs.push(SlotType::Value(array));
    emit(
        body,
        Opcode::MakeArrayRef,
        Operands::MakeArray {
            dst: 0,
            base: 0,
            count: 0,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let cancel = CancellationToken::default();
    let image = Published::link(verify(product), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let a = rooted(vm.run(FunctionRef::new(make), &[], &cancel).unwrap());
    let b = rooted(vm.run(FunctionRef::new(make), &[], &cancel).unwrap());
    let x = root_string(&mut vm, "a\0é");
    let y = root_string(&mut vm, "a\0é");
    let z = root_string(&mut vm, "a");
    for (tests, left, right, expected) in [
        ([same, different], &a, &a, true),
        ([same, different], &a, &b, false),
        ([equal, unequal], &x, &x, true),
        ([equal, unequal], &x, &y, true),
        ([equal, unequal], &x, &z, false),
    ] {
        for (entry, answer) in tests.into_iter().zip([expected, !expected]) {
            let result = vm.run(entry, &[Argument::Ref(left), Argument::Ref(right)], &cancel);
            assert!(matches!(result, Ok(Value::Scalar(bits)) if bits == u64::from(answer)));
        }
    }

    let long = "x".repeat(4097);
    let left = root_string(&mut vm, &long);
    let right = root_string(&mut vm, &long);
    for entry in [equal, unequal] {
        for invalid in 0..=4 {
            let token = CancellationToken::default();
            vm.with_execution([0, 0], &token, |execution| {
                execution.enter(entry, &[Argument::Ref(&left), Argument::Ref(&right)]).unwrap();
                // Bypass typed ingress after admission. An observer would
                // publish PC on every step, masking missing fault transfers.
                for (i, slot) in execution.scratch.refs[..2].iter_mut().enumerate() {
                    if invalid == 4 {
                        *slot = execution.heap.root_slot(a.root()).unwrap();
                    } else if invalid & (1 << i) != 0 {
                        *slot = GcSlot::NULL;
                    }
                }
                execution.scratch.scalars[0] = 71;
                token.cancel();
                let result = execution.run_loop(&mut FaultOrigin::Instruction);
                if invalid == 0 && !EXECUTION_CANCELLATION {
                    assert!(matches!(result, Ok(Value::Scalar(bits)) if bits == u64::from(entry == equal)));
                    return;
                }
                if invalid == 0 {
                    assert!(matches!(result, Err(Fault::Cancelled)));
                } else {
                    assert!(matches!(result, Err(Fault::Heap(GcError::InvalidSlot))));
                }
                let frame = execution.scratch.frames[0];
                assert_eq!(execution.image.function(entry).unwrap().record(frame.pc).opcode(),
                    if entry == equal { Opcode::StringEq } else { Opcode::StringNotEq });
                assert_eq!(execution.scratch.scalars[0], 71);
            });
        }
    }
}

#[test]
fn verified_join_copies_large_utf8_parts_in_order_and_accepts_empty_arrays() {
    let cancel = CancellationToken::default();
    let mut product = empty_product("join-window");
    let string = Ty::builtin(BuiltinType::String);
    let array = Ty::array(Box::new(string.clone()));
    let part = "a".repeat(4040) + "🦀é";
    product.modules[0].constants = [part.as_str(), "κ", "·"]
        .into_iter()
        .map(string_constant)
        .collect();

    let join = add_body(&mut product, "join", string.clone());
    parameter(&mut product, join, &array);
    parameter(&mut product, join, &string);
    let body = &mut product.functions[join];
    emit(
        body,
        Opcode::StringPartsJoin,
        Operands::Abc { a: 1, b: 0, c: 1 },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 1 });

    let separator = add_body(&mut product, "separator", string.clone());
    let body = &mut product.functions[separator];
    body.refs.push(SlotType::Value(string.clone()));
    emit(
        body,
        Opcode::LoadStringWide,
        Operands::Index { reg: 0, index: 2 },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let parts = add_body(&mut product, "parts", array.clone());
    let body = &mut product.functions[parts];
    body.refs = [array.clone(), string.clone(), string]
        .into_iter()
        .map(SlotType::Value)
        .collect();
    body.max_out_refs = 65;
    emit(
        body,
        Opcode::LoadString,
        Operands::Index { reg: 1, index: 0 },
    );
    emit(
        body,
        Opcode::LoadString,
        Operands::Index { reg: 2, index: 1 },
    );
    for position in 0..65 {
        emit(
            body,
            Opcode::MoveToOutRef,
            Operands::Ab {
                a: 3 + position,
                b: 1 + position % 2,
            },
        );
    }
    emit(
        body,
        Opcode::MakeArrayRef,
        Operands::MakeArray {
            dst: 0,
            base: 3,
            count: 65,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let singleton = add_body(&mut product, "singleton", array.clone());
    parameter(&mut product, singleton, &Ty::builtin(BuiltinType::String));
    let body = &mut product.functions[singleton];
    body.refs.push(SlotType::Value(array.clone()));
    body.max_out_refs = 1;
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
    emit(
        body,
        Opcode::MakeArrayRef,
        Operands::MakeArray {
            dst: 1,
            base: 2,
            count: 1,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 1 });

    let empty = add_body(&mut product, "empty", array.clone());
    let body = &mut product.functions[empty];
    body.refs.push(SlotType::Value(array));
    emit(
        body,
        Opcode::MakeArrayRef,
        Operands::MakeArray {
            dst: 0,
            base: 0,
            count: 0,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let image = Published::link(verify(product), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let separator = rooted(vm.run(FunctionRef::new(separator), &[], &cancel).unwrap());
    let expected = (0..65)
        .map(|i| if i % 2 == 0 { part.as_str() } else { "κ" })
        .collect::<Vec<_>>()
        .join("·");
    for (parts, expected) in [(parts, expected.as_str()), (empty, "")] {
        let parts = rooted(vm.run(FunctionRef::new(parts), &[], &cancel).unwrap());
        let joined = rooted(
            vm.run(
                FunctionRef::new(join),
                &[Argument::Ref(&parts), Argument::Ref(&separator)],
                &cancel,
            )
            .unwrap(),
        );
        drop(parts);
        // SAFETY: idle VM with explicit roots for the separator and result.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_eq!(text(&vm, &joined), expected);
        if !expected.is_empty() {
            // Wire literals are bounded below the copy batch size. Reuse a
            // joined string as a single part to exercise chunked dynamic copy.
            let single = rooted(
                vm.run(
                    FunctionRef::new(singleton),
                    &[Argument::Ref(&joined)],
                    &cancel,
                )
                .unwrap(),
            );
            drop(joined);
            let copied = rooted(
                vm.run(
                    FunctionRef::new(join),
                    &[Argument::Ref(&single), Argument::Ref(&separator)],
                    &cancel,
                )
                .unwrap(),
            );
            assert_eq!(text(&vm, &copied), expected);
        }
    }

    // Repeat one MiB leaf enough times to exceed the flat-string length
    // representation without allocating a multi-GiB test input or output.
    let large = root_string(&mut vm, &"x".repeat(1 << 20));
    let edge = vm.heap.root_slot(&large.root).unwrap();
    // SAFETY: the idle VM has no running banks; the String has an external root.
    let slot = unsafe {
        vm.heap
            .init_array(ArrayInit::RepeatRef(edge, 4096), |heap, bytes| {
                poll_heap(heap, &[], bytes)
            })
    }
    .unwrap();
    // SAFETY: no collection has happened since this allocation.
    let root = unsafe { vm.heap.root(slot) }.unwrap();
    let parts = TypedRoot {
        ty: Ty::array(Box::new(Ty::builtin(BuiltinType::String))),
        root,
    };
    let separator = root_string(&mut vm, "");
    let Err(error) = vm.run(
        FunctionRef::new(join),
        &[Argument::Ref(&parts), Argument::Ref(&separator)],
        &cancel,
    ) else {
        panic!("oversized join was accepted")
    };
    assert!(matches!(error.fault, Fault::StringTooLong));
    assert_idle(vm.dedicated.as_deref().unwrap());
}
