use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::contract::Shape,
    verify::groups::Action,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::SlotType},
    ids::FunctionRef,
    layout::transport::GroupLayout,
};
use kagari_source::source::SourceFile;
use kagari_types::{language::binding::option_declaration, scalar::BuiltinType, ty::Ty};

use super::{assert_vm_idle, core_native, function};
use crate::{
    api::compact_fixture::{compile_fixture, stripped_product},
    code::{
        Bindings, Published,
        tests::{
            add_body, emit, empty_product,
            projection::{ProjectionOnly, link_projected},
            verify,
        },
    },
    compact::jit::{JitMode, JitPreparationConfig},
    heap::{GcError, GcHeap, GcSlot},
    vm::{
        Argument, Fault, Returned, RuntimeLimits, Value, Vm,
        call::{Reply, ScriptCall},
        jit::boundary::BridgeSink,
        roots::RootSite,
        scratch::Registers,
        tests::compile,
    },
};

#[test]
fn native_group_requires_complete_publication_before_changing_pc_or_caller() {
    // The third payload of a triple can also be a valid pair marker.
    // Neither a missing trailer nor a longer reply may partially commit.
    check_reply(&[-1, 37], [u64::MAX, 37, 2, 0], [u64::MAX, 37, 2, 3]);
    check_reply(&[-1, 37, 2], [u64::MAX, 37, 2, 3], [u64::MAX, 37, 2, 0]);
}

fn check_reply(values: &[i32], valid: [u64; 4], wrong_width: [u64; 4]) {
    let width = values.len();
    let cancel = CancellationToken::default();
    let int = Ty::builtin(BuiltinType::I32);
    let tuple = Ty::tuple(vec![int.clone(); width]);
    let mut program = empty_product("group-return");
    let caller = add_body(&mut program, "caller", int.clone());
    let callee = add_body(&mut program, "callee", tuple.clone());

    let body = &mut program.functions[caller];
    body.refs.push(SlotType::Value(tuple.clone()));
    body.scalars.push(SlotType::Value(int.clone()));
    emit(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Ref(0),
            target: callee as u32,
        },
    );
    emit(
        body,
        Opcode::GetTupleFieldScalar,
        Operands::TupleField {
            receiver: 0,
            field: width as u32 - 1,
            dst: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });

    let body = &mut program.functions[callee];
    body.refs.push(SlotType::Value(tuple));
    body.scalars.push(SlotType::Value(int));
    body.max_out_scalars = width as u16;
    for (offset, &imm) in values.iter().enumerate() {
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm });
        emit(
            body,
            Opcode::MoveToOutScalar,
            Operands::Ab {
                a: 1 + offset as u32,
                b: 0,
            },
        );
    }
    emit(
        body,
        Opcode::MakeTuple,
        Operands::MakeTuple {
            ref_base: 0,
            scalar_base: 1,
            dst: 0,
        },
    );
    let return_pc = body.words.len();
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let staged = link_projected(verify(program), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let entry = FunctionRef::new(caller);
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(last) if last == valid[width-1]
    ));

    let mut malformed = valid;
    malformed[0] = u64::from(u32::MAX);
    let invalid = [
        (return_pc, [0; 4]),
        (return_pc, wrong_width),
        (return_pc, malformed),
        (return_pc - 1, valid),
        (0, valid),
    ];
    check_scalar_publication(
        &mut vm,
        entry,
        FunctionRef::new(callee),
        return_pc,
        width,
        &invalid,
        valid,
    );
}

#[test]
fn one_word_product_checks_its_marker_and_boolean_before_publication() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-flag-return.kgr"
    ));
    let (_, read) = function(&product, "read");
    let (wire, flag) = function(&product, "flag");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap()
        .start_pc;
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, flag].map(|id| staged.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let invalid = [(pc, [1, 0, 0, 0]), (pc, [1, 1, 2, 0]), (pc, [2, 1, 0, 0])];
    check_scalar_publication(&mut vm, entry, target, pc, 1, &invalid, [1, 1, 0, 0]);
}

#[test]
fn product_enum_reply_preserves_the_managed_edge_and_charges_the_whole_tree() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-product-enum.kgr"
    ));
    let (_, read) = function(&product, "read");
    let (wire, lookup) = function(&product, "lookup");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap()
        .start_pc;
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, lookup].map(|id| staged.function_ref(&id).unwrap());
    let banks = staged.revision.function(target).unwrap().bank_extents;
    let sizing = GcHeap::with_limit(1024);
    let charge =
        sizing.upcoming_tail_bytes(0, 1).unwrap() + sizing.upcoming_tail_bytes(1, 0).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let invalid = [(pc, [1, 1, 2, 0]), (pc, [2, 0, 2, 0])];
    check_scalar_publication(&mut vm, entry, target, pc, 2, &invalid, [0, u64::MAX, 2, 0]);
    vm.with_execution(banks, &cancel, |execution| {
        execution.enter(target, &[]).unwrap();
        let body = execution.image.function(target).unwrap();
        execution
            .enter_native_window(execution.scratch.frames[0], body)
            .unwrap();
        let shape = body.native_result().unwrap();
        assert_eq!(
            shape,
            GroupLayout::ProductEnum {
                product_tag: 0,
                scalar: BuiltinType::I64
            }
        );
        let dst = body.instruction(pc).a();
        let frame = body.values.as_deref().unwrap();
        let home = frame.home(dst as usize).unwrap();
        let mut regs = Registers {
            refs: &mut vec![GcSlot::NULL; frame.extent[0]],
            scalars: &mut vec![99; frame.extent[1]],
        };
        for [tag, bits] in [[1, 0], [0, 0], [0, u64::MAX]] {
            let result = execution
                .return_from_jit(body, pc, [tag, bits, 2, 0])
                .unwrap();
            let before = execution.heap.live_bytes();
            let Returned::Ref(value) = execution.managed_reply(result).unwrap() else {
                panic!("expected a managed Host result");
            };
            if tag == 0 {
                assert_eq!(execution.heap.live_bytes() - before, charge);
                // SAFETY: this argument-free frame has no other live edges.
                // The returned wrapper alone must keep its child alive.
                unsafe {
                    execution.heap.collect(&[value]).unwrap();
                    let ([child], []) = execution.heap.fields(value, Some(0)).unwrap() else {
                        panic!("expected a single product edge");
                    };
                    assert_eq!(
                        execution.heap.structure_generation(*child).unwrap(),
                        execution.image.epoch()
                    );
                    assert_eq!(
                        execution.heap.fields(*child, None),
                        Some((&[][..], &[bits][..]))
                    );
                }
            }
            regs.commit_result(
                execution.heap,
                Some(frame),
                ResultSlot::Ref(dst),
                Returned::Ref(value),
            )
            .unwrap();
            assert_eq!(regs.value(home).scalars[..2], [tag, bits]);
            let parts = execution.components(shape, value).unwrap();
            assert_eq!(parts.words.as_slice(), &[tag, bits]);
            assert!(parts.root.is_none());
        }
        let bare = execution.heap.alloc_leaf(0, &[0]).unwrap();
        // SAFETY: both children are live, with no intervening collection.
        // The tuple matches Found's tag and tails, including a genuine Id.
        let (wrong, tuple) = unsafe {
            let wrong = execution.heap.alloc_edge(0, bare).unwrap();
            let id = execution
                .heap
                .alloc_struct(execution.image.epoch(), &[], &[37])
                .unwrap();
            (wrong, execution.heap.alloc_tuple(&[id], &[]).unwrap())
        };
        assert!(matches!(
            regs.commit_result(
                execution.heap,
                Some(frame),
                ResultSlot::Ref(dst),
                Returned::Ref(tuple)
            ),
            Err(Fault::InvalidAggregateLayout)
        ));
        assert_eq!(regs.value(home).scalars[..2], [0, u64::MAX]);
        for slot in [bare, wrong, tuple] {
            assert!(matches!(
                execution.components(shape, slot),
                Err(Fault::InvalidAggregateLayout)
            ));
        }
    });
    assert_vm_idle(&vm, 0);
    let mut limited = Vm::dedicated(
        vm.view.revision.clone(),
        RuntimeLimits {
            max_heap_bytes: charge - 1,
            ..Default::default()
        },
    );
    limited.with_execution(banks, &cancel, |execution| {
        execution.enter(target, &[]).unwrap();
        let body = execution.image.function(target).unwrap();
        execution
            .enter_native_window(execution.scratch.frames[0], body)
            .unwrap();
        let result = execution.return_from_jit(body, pc, [0, 0, 2, 0]).unwrap();
        assert!(matches!(
            execution.managed_reply(result),
            Err(Fault::Heap(GcError::LimitExceeded))
        ));
        assert_eq!(execution.heap.live_bytes(), 0);
    });
    assert_vm_idle(&limited, 0);
}

#[test]
fn residual_reply_rejects_an_impossible_child_even_with_zero_payload() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-residual-return.kgr"
    ));
    let (_, read) = function(&product, "read");
    let (wire, stop) = function(&product, "stop");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap()
        .start_pc;
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, stop].map(|id| staged.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(u64::MAX)
    ));
    // Next comes first, reversing the Core ordinals. A nonzero middle
    // word is only possible on the Stop branch. Next(!) is impossible.
    let invalid = [(pc, [1, 0, 0, 3]), (pc, [0, 1, 0, 3]), (pc, [2, 1, 0, 3])];
    check_scalar_publication(&mut vm, entry, target, pc, 3, &invalid, [1, 1, 0, 3]);
    check_scalar_publication(&mut vm, entry, target, pc, 3, &[], [0, 0, u64::MAX, 3]);
}

fn check_scalar_publication(
    vm: &mut Vm,
    entry: FunctionRef,
    callee: FunctionRef,
    return_pc: usize,
    width: usize,
    invalid: &[(usize, [u64; 4])],
    valid: [u64; 4],
) {
    let cancel = CancellationToken::default();
    let banks = vm.view.revision.function(entry).unwrap().bank_extents;
    vm.with_execution(banks, &cancel, |execution| {
        execution.enter(entry, &[]).unwrap();
        let parent = execution.image.function(entry).unwrap();
        execution
            .enter_native_window(execution.scratch.frames[0], parent)
            .unwrap();
        let caller = execution.scratch.frames[0];
        let (call, site) = parent.native_site(caller.pc);
        let result = call.direct_result().unwrap();
        let Some(Action::Call {
            result: Some(home), ..
        }) = site
        else {
            panic!("expected a group destination");
        };
        let first = usize::from(home.first);
        execution.scratch.scalars[first..first + width].fill(99);
        let sink = BridgeSink::new(execution.scratch, caller, parent, result);
        let target = ScriptCall::direct(execution.image, callee).unwrap();
        let body = target.body;
        let child = execution
            .admit_script_call(
                parent,
                execution.call_handoff(caller, [call.a(), call.b()]),
                target,
                result,
                false,
            )
            .unwrap();
        for &(pc, reply) in invalid {
            assert!(matches!(
                execution.return_from_jit(body, pc, reply),
                Err(Fault::InvalidEntry)
            ));
            assert_eq!(execution.scratch.frames.as_slice(), &[caller, child]);
            assert_eq!(
                &execution.scratch.scalars[first..first + width],
                &[99; 3][..width]
            );
        }
        let returned = execution.return_from_jit(body, return_pc, valid).unwrap();
        let completed = *execution.scratch.frames.last().unwrap();
        assert_eq!(body.word_pc(completed.pc), return_pc);
        assert!(matches!(returned, Reply::Components(_)));
        assert!(matches!(
            execution.return_reply(sink, returned).unwrap(),
            Reply::Components(parts) if parts.words.as_slice() == &valid[..width]
        ));
        assert_eq!(execution.scratch.frames.as_slice(), &[caller]);
        assert_eq!(
            &execution.scratch.scalars[first..first + width],
            &valid[..width]
        );
    });
    assert_vm_idle(vm, 0);
}

#[test]
fn native_mixed_return_checks_tag_and_root_before_committing_either_bank() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../../tests/fixtures/compact-group-root-return.kgr"
    ));
    let (caller, read) = function(&product, "read");
    let (callee, choose) = function(&product, "choose");
    let site = |body, opcode| {
        product
            .instructions(body)
            .unwrap()
            .iter()
            .find(|op| op.opcode == opcode)
            .unwrap()
            .start_pc
    };
    let call_pc = site(caller, Opcode::CallDirect);
    let return_pc = site(callee, Opcode::ReturnRef);
    let staged = link_projected(product, &cancel).unwrap();
    let [entry, target] = [read, choose].map(|id| staged.function_ref(&id).unwrap());
    let banks = staged.revision.function(entry).unwrap().bank_extents;
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(37)
    ));
    for (active, managed) in [(true, false), (false, false), (true, true)] {
        vm.with_execution(banks, &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            let parent = execution.image.function(entry).unwrap();
            execution
                .enter_native_window(execution.scratch.frames[0], parent)
                .unwrap();
            let caller = execution.publish_pc(parent.exec_pc(call_pc));
            let (call, site) = parent.native_site(caller.pc);
            let result = call.direct_result().unwrap();
            let Some(Action::Call {
                result: Some(home), ..
            }) = site
            else {
                panic!("expected a mixed destination");
            };
            let ResultSlot::Ref(dest) = result else {
                panic!("missing canonical destination")
            };
            let dest = dest as usize;
            let first = usize::from(home.first);
            let epoch = execution.image.epoch();
            // SAFETY: both actors have one integer field and no edges.
            // No collection intervenes before their publication.
            let old = unsafe { execution.heap.alloc_struct(epoch, &[], &[19]) }.unwrap();
            execution.scratch.refs[dest] = old;
            execution.scratch.scalars[first..first + 2].fill(99);
            let sink = BridgeSink::new(execution.scratch, caller, parent, result);
            let invalid_sink = BridgeSink::new(execution.scratch, caller, parent, result);
            let target = ScriptCall::direct(execution.image, target).unwrap();
            let body = target.body;
            let child = execution
                .admit_script_call(
                parent,
                    execution.call_handoff(caller, [call.a(), call.b()]),
                    target,
                    result,
                    false,
                )
                .unwrap();
            let source = child.ref_base as usize + body.instruction(return_pc).a() as usize;
            let new = unsafe { execution.heap.alloc_struct(epoch, &[], &[37]) }.unwrap();
            let wrong = execution.heap.alloc_leaf(0, &[37]).unwrap();
            for (root, reply) in [
                (GcSlot::NULL, [1, 0, 6, 0]),
                (new, [0, 37, 6, 0]),
                (new, [1, 37, 6, 0]),
                (new, [1, 0, 2, 0]),
                (wrong, [1, 0, 6, 0]),
            ] {
                execution.scratch.refs[source] = root;
                assert!(matches!(
                    execution.return_from_jit(body, return_pc, reply),
                    Err(Fault::InvalidEntry)
                ));
                assert_eq!(execution.scratch.frames.as_slice(), &[caller, child]);
                assert_eq!(execution.scratch.refs[dest], old);
                assert_eq!(&execution.scratch.scalars[first..first + 2], &[99; 2]);
            }
            // A retained callee or a declined machine entry can return a
            // managed wrapper instead. Tag 1 requires an edge, not a scalar.
            let invalid = execution.heap.alloc_leaf(1, &[37]).unwrap();
            execution.scratch.refs[source] = invalid;
            assert!(matches!(
                execution.return_to_caller(child, Returned::Ref(invalid)),
                Err(Fault::InvalidAggregateLayout)
            ));
            // SAFETY: the leaf is a live edge with the wrong object kind.
            let invalid = unsafe { execution.heap.alloc_edge(1, wrong) }.unwrap();
            execution.scratch.refs[source] = invalid;
            assert!(matches!(
                execution.return_reply(invalid_sink, Reply::Value(Returned::Ref(invalid))),
                Err(Fault::InvalidEntry)
            ));
            assert_eq!(execution.scratch.frames.as_slice(), &[caller, child]);
            assert_eq!(execution.scratch.refs[dest], old);
            assert_eq!(&execution.scratch.scalars[first..first + 2], &[99; 2]);
            let (root, reply) = if active {
                (new, [1, 0, 6, 0])
            } else {
                (GcSlot::NULL, [0, 37, 6, 0])
            };
            if managed {
                // SAFETY: new is live and no poll precedes its publication.
                let wrapper = unsafe { execution.heap.alloc_edge(1, new) }.unwrap();
                execution.scratch.refs[source] = wrapper;
                execution.scratch.frames[0].publish(caller.pc, RootSite::Suspended);
                execution.heap.collect_after_next_allocation();
                execution.heap.alloc_leaf(0, &[0; 512]).unwrap();
                assert!(execution.heap.collection_due());
                execution.poll_tail([0, 0]).unwrap();
                assert!(!execution.heap.collection_due());
                assert_eq!(execution.scratch.refs[dest], old);
                let returned = execution
                    .return_reply(sink, Reply::Value(Returned::Ref(wrapper)))
                    .unwrap();
                assert!(matches!(returned, Reply::Components(parts) if parts.root == Some(new)));
            } else {
                execution.scratch.refs[source] = root;
                let returned = execution.return_from_jit(body, return_pc, reply).unwrap();
                assert!(matches!(execution.return_reply(sink, returned).unwrap(), Reply::Components(parts) if parts.root == Some(root)));
            }
            assert_eq!(execution.scratch.frames.len(), 1);
            assert_eq!(execution.scratch.frames[0].pc, caller.pc, "a bridge cannot advance the ingress");
            assert_eq!(execution.scratch.refs[dest], root);
            assert_eq!(&execution.scratch.scalars[first..first + 2], &reply[..2]);
        });
        assert_vm_idle(&vm, 0);
    }
}

#[test]
fn native_integer_flag_consumers_receive_complete_replies_or_keep_the_old_destination() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "integers.kgr",
        include_str!("../../../../tests/fixtures/compact-integer-groups.kgr"),
    );
    // This source-free consumer tests ordinal zero without reading the
    // payload. After reordering this one application it observes None.
    let mut draft = compile_fixture(file, None, &["num"], &cancel);
    let option = option_declaration();
    for definition in draft.modules.iter_mut().flat_map(|m| &mut m.layouts) {
        if let Shape::Enumeration { layout, units } = &mut definition.shape
            && layout.declaration == option
            && layout.arguments == [Ty::builtin(BuiltinType::I64)]
        {
            layout.variants.swap(0, 1);
            units.swap(0, 1);
        }
    }
    let product = stripped_product(draft, &cancel);
    let sites = ["flag", "present"].map(|name| {
        let (id, identity) = function(&product, name);
        let pc = product
            .instructions(id)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::CallNative)
            .unwrap()
            .start_pc;
        (identity, pc)
    });
    let config =
        JitPreparationConfig::new(JitMode::Eager, Arc::new(ProjectionOnly::default()), false);
    let staged = Published::link_initial(
        product,
        Bindings {
            native: Some(Arc::new(core_native(&cancel))),
            ..Bindings::default()
        },
        &config,
        &cancel,
    )
    .unwrap();
    let sites = sites.map(|(id, pc)| (staged.function_ref(&id).unwrap(), pc));
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let min = i64::MIN as u64;
    for (input, pair, option) in [
        ([0, 0], [0, 0], [1, 0]),
        ([min, 0], [min, 0], [1, min]),
        ([i64::MAX as u64, 1], [min, 1], [0, 0]),
    ] {
        for ((entry, pc), expected, flag) in
            [(sites[0], pair, pair[1]), (sites[1], option, 1 - option[0])]
        {
            let args = input.map(Argument::Scalar);
            assert!(
                matches!(vm.run(entry, &args, &cancel).unwrap(), Value::Scalar(bits) if bits == flag)
            );
            let banks = vm.view.revision.function(entry).unwrap().bank_extents;
            for interrupt in [true, false] {
                let token = CancellationToken::default();
                vm.with_execution(banks, &token, |execution| {
                    execution.enter(entry, &args).unwrap();
                    let body = execution.image.function(entry).unwrap();
                    execution
                        .enter_native_window(execution.scratch.frames[0], body)
                        .unwrap();
                    let frame = execution.publish_site(body.exec_pc(pc), RootSite::Suspended);
                    let (op, transfer) = body.native_site(frame.pc);
                    let Some(Action::Call {
                        base: None,
                        result: Some(home),
                    }) = transfer
                    else {
                        panic!("expected an ordinary component reply");
                    };
                    let result = op.direct_result().unwrap();
                    let linked = execution
                        .image
                        .native_call(op.extension().function_target());
                    let handoff = execution.call_handoff(frame, [op.a(), op.b()]);
                    let start = usize::from(home.first);
                    let root = usize::from(home.logical);
                    let old = execution.heap.alloc_leaf(0, &[9]).unwrap();
                    execution.scratch.refs[root] = old;
                    execution.scratch.scalars[start - 1..start + 3].fill(77);
                    let base = op.b() as usize;
                    execution.scratch.scalars[base..base + 2].copy_from_slice(&input);
                    let next = execution.scratch.scalars[start + 2];
                    if interrupt {
                        token.cancel();
                    }
                    let reply = execution.call_linked_native(frame, result, linked, handoff);
                    let words = if interrupt && EXECUTION_CANCELLATION {
                        assert!(matches!(reply, Err(Fault::Cancelled)));
                        assert_eq!(execution.scratch.refs[root], old);
                        [77, 77]
                    } else {
                        let Reply::Components(parts) = reply.unwrap() else {
                            panic!("incomplete integer reply")
                        };
                        assert_eq!(parts.words.as_slice(), &expected);
                        assert!(execution.scratch.refs[root].is_null());
                        expected
                    };
                    assert_eq!(
                        &execution.scratch.scalars[start - 1..start + 3],
                        &[77, words[0], words[1], next]
                    );
                    assert_eq!(execution.scratch.frames[0].pc, frame.pc);
                });
            }
        }
    }
}
