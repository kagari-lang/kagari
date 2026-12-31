use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::{
    patch::{Part, Patch},
    program::{
        CompactFunction, Origin,
        contract::{Layout, Shape},
    },
    verify::{Rule, VerifyError},
    word::{AggregateMember, DecodedInstruction, ResultSlot, decode_at, encode, read::Dispatch},
};
use kagari_exec::{
    abi::representation::SlotType,
    layout::{StructFieldLayout, StructLayout},
};
use std::assert_matches;

use crate::{
    code::{
        aggregate::AggregateSite,
        tests::{empty_product, patch, rejected, with_operands},
    },
    vm::{Returned, scratch::Registers},
};

use super::{
    Argument, BuiltinType, CallFrame, CancellationToken, Execution, Fault, FaultOrigin,
    FunctionRef, GcError, GcHeap, GcSlot, Opcode, Operands, Published, RuntimeLimits, Scratch,
    SharedProgram, Ty, TypedRoot, Value, VerifiedCompactProgram, Vm, add_body, assert_idle,
    compile, compile_as, compile_draft, compile_with_level, emit, parameter, verify,
};
use kagari_mir::passes::OptLevel;
use kagari_types::{ty::TyKind, visibility::Visibility};
use std::sync::Arc;

const AGGREGATES: &str = include_str!("../../../tests/fixtures/compact-kernel-aggregates.kgr");
const TUPLES: &str = include_str!("../../../tests/fixtures/compact-kernel-tuples.kgr");

fn wire_body(product: &VerifiedCompactProgram, name: &str) -> FunctionRef {
    let index = product
        .program()
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some(name))
        .unwrap();
    FunctionRef::new(index)
}

fn rewrite(body: &mut CompactFunction, site: DecodedInstruction, operands: Operands) {
    let words = encode(site.opcode, operands).unwrap();
    body.words[site.start_pc..site.next_pc].copy_from_slice(words.as_words());
}

#[test]
fn compiled_aggregates_preserve_member_order_and_gc_roots_through_calls() {
    let cancel = CancellationToken::default();
    let product = compile(AGGREGATES);
    let make = product
        .function(wire_body(&product, "make"))
        .unwrap()
        .identity
        .clone();
    let read = product
        .function(wire_body(&product, "read"))
        .unwrap()
        .identity
        .clone();
    let image = Published::link(product, &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let scratch = vm.dedicated.as_deref_mut().unwrap();
    let mut consumed = None;
    let mut collected_with_staging = false;
    let mut checked_empty = false;
    let mut observe = |heap: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        let body = image.revision.code.body(frame.body).unwrap();
        let ref_out = frame.ref_base as usize + body.local_refs;
        let scalar_out = frame.scalar_base as usize + body.local_scalars;
        if let Some((function, unused)) = consumed.take() {
            assert_eq!(frame.body, function);
            if let Some(extra) = unused {
                // SAFETY: publication finished and the complete active root bank
                // is available. The staged object has no other owner.
                unsafe {
                    heap.collect_with_weak(&scratch.refs, |marked| {
                        assert!(!marked.is_marked(extra));
                    })
                }
                .unwrap();
                checked_empty = true;
            }
            assert!(scratch.refs[ref_out..].iter().all(|slot| slot.is_null()));
            // Subsequent operations must stage fresh inputs regardless of the
            // bits left by this constructor.
            scratch.scalars[scalar_out..].fill(u64::MAX);
        }
        if !matches!(op, Opcode::MakeStruct | Opcode::MakeEnum) {
            return;
        }
        let mut unused = None;
        if op == Opcode::MakeEnum {
            let site = body.record(frame.pc).extension().bits();
            if matches!(
                body.aggregate_site(site),
                AggregateSite::Construct { counts: [0, 0], .. }
                    | AggregateSite::InlineEnum { payload: false, .. }
            ) {
                // Packet::Empty ignores all inputs. Model an extra staged
                // reference with no owner outside the outgoing window.
                let extra = heap.alloc_leaf(0, &[]).unwrap();
                scratch.refs[ref_out] = extra;
                unused = Some(extra);
            } else {
                assert!(scratch.refs[ref_out..].iter().any(|slot| !slot.is_null()));
                collected_with_staging = true;
            }
            // SAFETY: every staged value (including the fresh weak key) is
            // still in the complete root bank until the constructor runs.
            unsafe {
                heap.collect_with_weak(&scratch.refs, |marked| {
                    if let Some(extra) = unused {
                        assert!(marked.is_marked(extra));
                    }
                })
            }
            .unwrap();
        }
        consumed = Some((frame.body, unused));
    };
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image.revision,
        scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    };
    assert!(matches!(
        execution.run(image.revision.entry().unwrap(), &[]).unwrap(),
        Value::Scalar(14_325)
    ));
    let make = image.function_ref(&make).unwrap();
    let read = image.function_ref(&read).unwrap();
    for (mode, expected) in [(1, 81), (2, 1)] {
        let Value::Ref(packet) = execution.run(make, &[Argument::Scalar(mode)]).unwrap() else {
            panic!("expected rooted packet");
        };
        assert!(
            matches!(execution.run(read, &[Argument::Ref(&packet)]).unwrap(), Value::Scalar(bits) if bits == expected)
        );
    }
    drop(execution);
    assert_idle(scratch);
    assert!(collected_with_staging);
    assert!(checked_empty);
    // Data and Spare allocate. Empty is immediate only on a wide root.
    assert_eq!(
        scratch.general_enum_effects,
        if cfg!(target_pointer_width = "64") {
            2
        } else {
            3
        }
    );
    assert!(consumed.is_none());
}

#[test]
fn frame_values_publish_only_the_active_edges_and_fall_back_as_a_whole() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../tests/fixtures/compact-frame-values.kgr"
    ));
    let [player, enemy, exercise, score, points, large, replace] = [
        "player", "enemy", "exercise", "score", "points", "large", "replace",
    ]
    .map(|name| wire_body(&product, name));
    let image = Published::link(product, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
    let [p, e] = [player, enemy].map(|entry| {
        let Value::Ref(edge) = vm.run(entry, &[], &cancel).unwrap() else {
            panic!("expected an object")
        };
        edge
    });
    let [p_slot, e_slot] = [&p, &e].map(|value| vm.heap.root_slot(value.root()).unwrap());
    let [score, points] = [score, points].map(|f| image.body_index(f).unwrap());
    let missing_payload = vm.heap.alloc_leaf(0, &[]).unwrap();
    // SAFETY: the deliberately short tail remains rooted for all attempted commits.
    let _kept = unsafe { vm.heap.root(missing_payload) }.unwrap();
    let mut stale_stage = None;
    let mut overwrites = 0;
    let mut visits = [0; 5];
    let replacement = image.body_index(replace).unwrap();
    let mut checked_empty = false;
    let mut inspect = |heap: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        let body = image.code.body(frame.body).unwrap();
        if let Some(range) = stale_stage.take() {
            let roots: &[GcSlot] = &scratch.refs[range];
            assert!(roots.iter().all(|root| root.is_null()));
            overwrites += 1;
        }
        if op == Opcode::MoveToOutRef
            && let Some(map) = &body.values
        {
            let record = body.record(frame.pc);
            let stage = map.stage(record.a() as usize);
            if map.home(record.b() as usize).is_none() && stage.capacity.roots != 0 {
                assert_eq!(record.dispatch, Dispatch::ComponentStage);
                let first = frame.absolute(stage.start).roots;
                let range = first..first + usize::from(stage.capacity.roots);
                scratch.refs[range.clone()].fill(e_slot);
                stale_stage = Some(range);
            }
        }
        if frame.body == replacement
            && op == Opcode::MakeEnum
            && let Some(access) = body.access(frame.pc)
            && access.case == 1
        {
            // Reuse a populated home, first for a managed reply and then
            // for the actual constructor feeding a wide array store.
            let dst = access.output.unwrap();
            let layout = body.values.as_deref().unwrap();
            let first = layout.home(usize::from(dst)).unwrap().start.scalars;
            let mut registers = scratch.registers(frame);
            let empty = heap.alloc_leaf(1, &[]).unwrap();
            registers.scalars[first..first + 2].copy_from_slice(&[0, 7]);
            registers
                .commit_result(
                    heap,
                    Some(layout),
                    ResultSlot::Ref(dst.into()),
                    Returned::Ref(empty),
                )
                .unwrap();
            assert_eq!(registers.scalars[first..first + 2], [1, 0]);
            registers.scalars[first..first + 2].copy_from_slice(&[0, 7]);
            checked_empty = true;
        }
        if frame.pc != body.entry_pc || !(frame.body == score || frame.body == points) {
            return;
        }
        // The child owns the input now. A stale copy in either outgoing
        // window could keep a dead alternative alive in the suspended frame.
        let parent = scratch.frames[scratch.frames.len() - 2];
        let owner = image.code.body(parent.body).unwrap();
        let layout = owner.values.as_ref().unwrap();
        let base = parent.ref_base as usize;
        for range in [
            owner.local_refs..owner.bank_extents[0],
            layout.locals.roots..layout.extent[0],
        ] {
            assert!(
                scratch.refs[base + range.start..base + range.end]
                    .iter()
                    .all(|slot| slot.is_null())
            );
        }
        let home = body.values.as_ref().unwrap().home(0).unwrap();
        let start = frame.absolute(home.start);
        let tag = scratch.scalars[start.scalars] as usize;
        if frame.body == score && tag == 1 {
            // Both needs a tuple edge. Reject its incomplete transfer before
            // replacing One's tag or either of its physical root positions.
            assert!(matches!(
                scratch.registers(frame).commit_result(
                    heap,
                    body.values.as_deref(),
                    ResultSlot::Ref(0),
                    Returned::Ref(missing_payload)
                ),
                Err(Fault::InvalidAggregateLayout)
            ));
            assert_eq!(scratch.scalars[start.scalars], 1);
            assert!(scratch.refs[frame.ref_base as usize].is_null());
        }
        let slots = &scratch.refs[start.roots..start.plus(home.layout.width).roots];
        let sample = if frame.body == score { tag } else { 3 + tag };
        match sample {
            0 => assert_eq!(slots, [p_slot, e_slot]),
            1 => assert_eq!(slots, [p_slot, GcSlot::NULL]),
            2 => assert_eq!(slots, [GcSlot::NULL; 2]),
            3 => assert_eq!(slots, [p_slot]),
            4 => assert_eq!(slots, [e_slot]),
            _ => panic!("unrecognized alternative"),
        }
        assert!(scratch.refs[frame.ref_base as usize].is_null());
        visits[sample] += 1;
        // SAFETY: the active banks hold the complete admitted values.
        unsafe { heap.collect(&scratch.refs) }.unwrap();
    };
    let bytes = vm.heap.live_bytes();
    vm.heap.fail_object_allocation = true;
    let scratch = vm.dedicated.as_deref_mut().unwrap();
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image,
        scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut inspect),
    };
    for i in 0..5 {
        let called = execution
            .run(
                exercise,
                &[Argument::Ref(&p), Argument::Ref(&e), Argument::Scalar(i)],
            )
            .unwrap();
        assert!(matches!(called, Value::Scalar(total) if total == 3 * i + 20));
    }
    assert_idle(execution.scratch);
    assert_eq!(execution.heap.live_bytes(), bytes);
    assert!(execution.heap.fail_object_allocation);
    execution.heap.fail_object_allocation = false;
    let Value::Ref(array) = execution.run(replace, &[Argument::Scalar(7)]).unwrap() else {
        panic!("expected a wide array")
    };
    drop(execution);
    assert_eq!(visits, [5; 5]);
    assert!(overwrites > 0);
    assert!(checked_empty);
    let slot = vm.heap.root_slot(array.root()).unwrap();
    // SAFETY: the returned array remains rooted while reading its first element.
    assert_eq!(unsafe { vm.heap.array_wide(slot, 0) }.unwrap(), [1, 0]);
    assert_idle(scratch);
    vm.heap.fail_object_allocation = true;

    // A large alternative disqualifies the type, even on the small arm.
    let Err(error) = vm.run(large, &[], &cancel) else {
        panic!("expected a managed constructor")
    };
    assert!(matches!(
        error.fault,
        Fault::Heap(GcError::AllocationFailure)
    ));
    let location = error.location.unwrap();
    let body = image.code.body(location.body).unwrap();
    assert_eq!(body.instruction(location.pc).opcode(), Opcode::MakeEnum);
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn wide_field_update_does_not_alias_the_first_scalar() {
    let cancel = CancellationToken::default();
    let fields: String = (0..=256).map(|i| format!("var f{i}: i32,")).collect();
    let product = compile(&format!(
        "pub struct Wide {{ {fields} }}
         pub fn update(w: Wide) -> i32 {{ w.f256 += 1; w.f0 * 1000 + w.f256 }}"
    ));
    let update = wire_body(&product, "update");
    let ty = product.function(update).unwrap().signature.params[0].clone();
    let image = Published::link(product, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let mut values = [0; 257];
    values[256] = 256;
    // SAFETY: Wide has only i32 fields, and no collection precedes rooting.
    let root = unsafe {
        let slot = vm
            .heap
            .alloc_struct(vm.view.revision.epoch(), &[], &values)
            .unwrap();
        vm.heap.root(slot).unwrap()
    };
    let wide = TypedRoot { ty, root };
    assert!(matches!(
        vm.run(update, &[Argument::Ref(&wide)], &cancel).unwrap(),
        Value::Scalar(257)
    ));
}

#[test]
fn staged_products_fit_the_parent_allocation() {
    let cancel = CancellationToken::default();
    let program = compile(include_str!(
        "../../../tests/fixtures/compact-product-fields.kgr"
    ));
    let segment = wire_body(&program, "segment");
    let image = Published::link(program, &cancel).unwrap().revision;
    let bytes = GcHeap::with_limit(1024).upcoming_tail_bytes(0, 4).unwrap();
    let mut vm = Vm::dedicated(
        image,
        RuntimeLimits {
            max_heap_bytes: bytes,
            ..RuntimeLimits::default()
        },
    );
    let Value::Ref(result) = vm.run(segment, &[], &cancel).unwrap() else {
        panic!()
    };
    let slot = vm.heap.root_slot(result.root()).unwrap();
    // SAFETY: the returned segment stays rooted through this read.
    assert_eq!(unsafe { vm.heap.scalars(slot) }.unwrap(), [10, 3, 12, 3]);
    assert_eq!(vm.heap.live_bytes(), bytes);
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn mixed_snapshots_trace_both_neighbors_of_an_inline_product() {
    let cancel = CancellationToken::default();
    let program = compile(include_str!(
        "../../../tests/fixtures/compact-product-fields.kgr"
    ));
    let [make, replace, read] = ["make", "replace", "read"].map(|name| wire_body(&program, name));
    let image = Published::link(program, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let Value::Ref(owner) = vm.run(make, &[], &cancel).unwrap() else {
        panic!()
    };
    let Value::Ref(old) = vm.run(replace, &[Argument::Ref(&owner)], &cancel).unwrap() else {
        panic!()
    };
    let parent = vm.heap.root_slot(owner.root()).unwrap();
    let before = vm.heap.root_slot(old.root()).unwrap();
    // SAFETY: both roots remain live through these non-collecting reads.
    let [left, right] = unsafe {
        // The trailing empty field consumes neither an edge nor a word.
        let &[after] = vm.heap.refs(parent).unwrap() else {
            panic!()
        };
        assert!(vm.heap.scalars(parent).unwrap().is_empty());
        assert_eq!(vm.heap.scalars(before).unwrap(), [2, 3]);
        assert_eq!(vm.heap.scalars(after).unwrap(), [8, 3]);
        let &[left, right] = vm.heap.refs(after).unwrap() else {
            panic!()
        };
        assert_eq!(vm.heap.refs(before).unwrap(), [left, right]);
        [left, right]
    };
    drop(owner);
    // SAFETY: only the returned snapshot can now retain either counter.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run(read, &[Argument::Ref(&old)], &cancel),
        Ok(Value::Scalar(11_254))
    ));
    drop(old);
    // SAFETY: observe the weak keys before sweeping their slots.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert!(!marked.is_marked(left));
            assert!(!marked.is_marked(right));
        })
    }
    .unwrap();
}

#[test]
fn compact_field_ordinals_span_both_sides_of_the_u16_physical_boundary() {
    let cancel = CancellationToken::default();
    let mut program = empty_product("field-offsets");
    let module = &mut program.modules[0];
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let scalar = Ty::builtin(BuiltinType::U32);
    let mut add = |name: &str, is_value: bool, fields: Vec<Ty>| {
        let declaration = root.child(DefinitionKind::Struct, name, 0).unwrap();
        let fields = fields
            .into_iter()
            .enumerate()
            .map(|(i, ty)| {
                let name = format!("f{i}");
                StructFieldLayout {
                    declaration: declaration.child(DefinitionKind::Field, &name, 0).unwrap(),
                    name,
                    ty,
                    mutable: !is_value,
                    visibility: Visibility::Public,
                }
            })
            .collect();
        let layout = StructLayout {
            declaration,
            arguments: vec![],
            is_value,
            fields,
        };
        let ty = layout.application();
        module.layouts.push(Layout {
            access: Visibility::Public,
            shape: Shape::Structure(layout),
        });
        ty
    };
    let pair = add("Pair", true, vec![scalar.clone(), scalar.clone()]);
    let mut fields = vec![pair; 32_767];
    fields.extend([scalar.clone(), scalar.clone(), scalar.clone()]);
    let owner = add("Wide", false, fields);
    module.structures.push(owner.clone());

    // Exchange the final two physical words independently. The second
    // coordinate would alias the first word if prepared as a u16.
    for field in [32_768, 32_769] {
        let entry = add_body(&mut program, &format!("edit{field}"), scalar.clone());
        parameter(&mut program, entry, &owner);
        parameter(&mut program, entry, &scalar);
        let body = &mut program.functions[entry];
        body.scalars.push(SlotType::Value(scalar.clone()));
        emit(
            body,
            Opcode::GetStructFieldScalar,
            Operands::AggregateRead {
                receiver: 0,
                dst: 1,
                layout: 0,
                member: AggregateMember::Field(field),
            },
        );
        emit(
            body,
            Opcode::SetStructFieldScalar,
            Operands::StructFieldWrite {
                receiver: 0,
                src: 0,
                layout: 0,
                field,
            },
        );
        emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    }
    let product = verify(program);
    let image = Published::link(product, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let mut data = vec![0; 65_537];
    data[0] = 42;
    data[65_535..].copy_from_slice(&[11, 22]);
    // SAFETY: every scalar is a valid u32, and the extended header
    // carries the exact tail extent. Root before the next allocation.
    let root = unsafe {
        let slot = vm
            .heap
            .alloc_struct(vm.view.revision.epoch(), &[], &data)
            .unwrap();
        vm.heap.root(slot).unwrap()
    };
    let wide = TypedRoot { ty: owner, root };
    for (i, expected) in [11, 22, 33, 44].into_iter().enumerate() {
        let new = expected + 22;
        let result = vm
            .run(
                FunctionRef::new(i % 2),
                &[Argument::Ref(&wide), Argument::Scalar(new)],
                &cancel,
            )
            .unwrap();
        assert!(matches!(result, Value::Scalar(old) if old == expected));
    }
    let slot = vm.heap.root_slot(wide.root()).unwrap();
    // SAFETY: the typed root stays live throughout this scalar observation.
    let tail = unsafe { vm.heap.scalars(slot) }.unwrap();
    assert_eq!(tail.len(), 65_537);
    assert_eq!(tail[0], 42);
    assert_eq!(&tail[65_535..], [55, 66]);
}

#[test]
fn tuples_reconstruct_only_the_assigned_value_and_trace_shared_fields() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile_with_level("compact-kernel-tuples.kgr", TUPLES, level);
        let identity = |name| {
            product
                .function(wire_body(&product, name))
                .unwrap()
                .identity
                .clone()
        };
        let (escape, read) = (identity("escape"), identity("read"));
        let image = Published::link(product, &cancel).unwrap();
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        assert!(matches!(
            vm.run(image.revision.entry().unwrap(), &[], &cancel)
                .unwrap(),
            Value::Scalar(832_432)
        ));

        let Value::Ref(packet) = vm
            .run(image.function_ref(&escape).unwrap(), &[], &cancel)
            .unwrap()
        else {
            panic!("expected a rooted tuple");
        };
        // SAFETY: no execution is active; the external tuple root is registered.
        // Its Counter field has no independent root after the factory returns.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert!(matches!(
            vm.run(
                image.function_ref(&read).unwrap(),
                &[Argument::Ref(&packet)],
                &cancel
            )
            .unwrap(),
            Value::Scalar(52)
        ));
    }
}

#[test]
fn tuple_verifier_checks_receiver_field_exact_bank_type_and_staged_order() {
    let cancel = CancellationToken::default();
    let product = compile(TUPLES);
    let read = wire_body(&product, "read");
    let read_fn = product.function(read).unwrap();
    let non_tuple = read_fn
        .refs
        .iter()
        .position(|slot| matches!(slot.semantic_type().kind(), TyKind::Struct(_)))
        .unwrap() as u32;
    let site = *product
        .instructions(read)
        .unwrap()
        .iter()
        .find(|site| {
            site.opcode == Opcode::GetTupleFieldScalar
                && matches!(site.operands, Operands::TupleField { field: 0, .. })
        })
        .unwrap();
    let Operands::TupleField { receiver, dst, .. } = site.operands else {
        unreachable!()
    };
    for (receiver, field, reason) in [
        (non_tuple, 0, "exact tuple value required"),
        (receiver, 3, "tuple field index"),
        (receiver, 1, "tuple field result bank or uninhabited type"),
        (receiver, 2, "local operand exact type"),
    ] {
        let mut edited = product.program().clone();
        rewrite(
            &mut edited.functions[read.index()],
            site,
            Operands::TupleField {
                receiver,
                dst,
                field,
            },
        );
        assert_matches!(
            VerifiedCompactProgram::new(edited, &cancel).unwrap_err(),
            VerifyError::InvalidProduct { reason: actual, .. } if actual == reason
        );
    }

    let pack = wire_body(&product, "pack");
    let code = product.instructions(pack).unwrap();
    let make = code
        .iter()
        .position(|site| site.opcode == Opcode::MakeTuple)
        .unwrap();
    let Operands::MakeTuple { scalar_base, .. } = code[make].operands else {
        unreachable!()
    };
    let staged = |reg| {
        *code[..make]
            .iter()
            .rev()
            .find(|site| {
                site.opcode == Opcode::MoveToOutScalar
                    && matches!(site.operands, Operands::Ab { a, .. } if a == reg)
            })
            .unwrap()
    };
    let Operands::Ab { b: flag, .. } = staged(scalar_base + 1).operands else {
        unreachable!()
    };
    let mut edited = product.program().clone();
    rewrite(
        &mut edited.functions[pack.index()],
        staged(scalar_base),
        Operands::Ab {
            a: scalar_base,
            b: flag,
        },
    );
    assert_matches!(
        VerifiedCompactProgram::new(edited, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped tuple field",
            ..
        }
    );
}

#[test]
fn verified_enum_tag_reads_ordinal_and_wrong_variant_payload_traps_before_reading() {
    let cancel = CancellationToken::default();
    let product = compile(AGGREGATES);
    let make = wire_body(&product, "make");
    let read = wire_body(&product, "read");
    let mut edited = product.program().clone();
    let site = *product
        .instructions(read)
        .unwrap()
        .iter()
        .find(|site| site.opcode == Opcode::GetEnumPayloadRef)
        .unwrap();
    let Operands::AggregateRead {
        receiver,
        dst,
        layout,
        member: AggregateMember::Payload { variant: 0, field },
    } = site.operands
    else {
        panic!("expected Data payload projection");
    };
    // The Spare payload has the same widths and types. The compact verifier
    // proves the projected type but cannot prove that Spare reaches this site.
    rewrite(
        &mut edited.functions[read.index()],
        site,
        Operands::AggregateRead {
            receiver,
            dst,
            layout,
            member: AggregateMember::Payload { variant: 1, field },
        },
    );

    // The emitter currently uses TestEnumVariant, not EnumTag. The manually
    // added probe has no authored declaration, so verify this edited artifact
    // with synthetic origins rather than an inapplicable source manifest.
    edited.source_manifest = None;
    for body in &mut edited.functions {
        for entry in &mut body.debug.origins {
            entry.origin = Origin::Synthetic;
        }
    }
    let u32_ty = Ty::builtin(BuiltinType::U32);
    let packet_ty = edited.functions[read.index()].signature.params[0].clone();
    let ordinal = add_body(&mut edited, "ordinal_probe", u32_ty.clone());
    parameter(&mut edited, ordinal, &packet_ty);
    let probe = &mut edited.functions[ordinal];
    probe.scalars.push(SlotType::Value(u32_ty));
    emit(
        probe,
        Opcode::EnumTag,
        Operands::AggregateRead {
            receiver: 0,
            dst: 0,
            layout,
            member: AggregateMember::Tag,
        },
    );
    emit(probe, Opcode::ReturnScalar, Operands::A { a: 0 });

    let image = Published::link(verify(edited), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let Value::Ref(packet) = vm.run(make, &[Argument::Scalar(0)], &cancel).unwrap() else {
        panic!("expected Data packet");
    };
    let body = vm.view.revision.function(read).unwrap();
    let banks = body.bank_extents;
    vm.with_execution(banks, &cancel, |execution| {
        execution.enter(read, &[Argument::Ref(&packet)]).unwrap();
        let mut origin = FaultOrigin::Instruction;
        // Do not install an observer: it would publish the PC before the leaf
        // attempt and hide a missing publication on the fault path.
        assert!(matches!(
            execution.run_loop(&mut origin),
            Err(Fault::WrongEnumVariant {
                expected: 1,
                actual: 0
            })
        ));
        let location = execution.location(origin).unwrap();
        assert_eq!(location.pc, site.start_pc);
        assert_eq!(location.function.declaration.name(), Some("read"));
        let refs = &execution.scratch.refs;
        assert_eq!(
            refs[receiver as usize],
            execution.heap.root_slot(packet.root()).unwrap()
        );
        assert!(
            refs[dst as usize].is_null(),
            "failed projection published an edge"
        );
    });
    assert_idle(vm.dedicated.as_deref().unwrap());
    let Value::Ref(packet) = vm.run(make, &[Argument::Scalar(2)], &cancel).unwrap() else {
        panic!("expected Empty packet");
    };
    assert!(matches!(
        vm.run(
            FunctionRef::new(ordinal),
            &[Argument::Ref(&packet)],
            &cancel
        )
        .unwrap(),
        Value::Scalar(2)
    ));
}

fn unguarded_projection(
    product: VerifiedCompactProgram,
    make: FunctionRef,
    read: FunctionRef,
) -> (VerifiedCompactProgram, FunctionRef, usize) {
    let mut edited = product.program().clone();
    let ty = edited.functions[make.index()].signature.result.clone();
    let site = product
        .instructions(read)
        .unwrap()
        .iter()
        .find(|site| site.opcode == Opcode::GetEnumPayloadRef)
        .unwrap();
    let Operands::AggregateRead { layout, dst, .. } = site.operands else {
        unreachable!()
    };
    let leaf = edited.functions[read.index()].refs[dst as usize].clone();
    // A checked unguarded projection must fail at the payload instruction,
    // even when the expected payload is represented by the receiver itself.
    edited.source_manifest = None;
    for body in &mut edited.functions {
        for entry in &mut body.debug.origins {
            entry.origin = Origin::Synthetic;
        }
    }
    let ordinal = add_body(&mut edited, "lookup_ordinal", Ty::builtin(BuiltinType::U32));
    parameter(&mut edited, ordinal, &ty);
    let probe = &mut edited.functions[ordinal];
    probe
        .scalars
        .push(SlotType::Value(Ty::builtin(BuiltinType::U32)));
    probe.refs.push(leaf);
    emit(
        probe,
        Opcode::EnumTag,
        Operands::AggregateRead {
            receiver: 0,
            dst: 0,
            layout,
            member: AggregateMember::Tag,
        },
    );
    let pc = probe.words.len();
    emit(
        probe,
        Opcode::GetEnumPayloadRef,
        Operands::AggregateRead {
            receiver: 0,
            dst: 1,
            layout,
            member: AggregateMember::Payload {
                variant: 1,
                field: 0,
            },
        },
    );
    emit(probe, Opcode::ReturnScalar, Operands::A { a: 0 });
    (verify(edited), FunctionRef::new(ordinal), pc)
}

#[test]
fn nested_projection_preserves_the_child_and_faults_before_publication() {
    let cancel = CancellationToken::default();
    let product = compile(include_str!(
        "../../../tests/fixtures/compact-kernel-enum-segment.kgr"
    ));
    let make = wire_body(&product, "nest");
    let read = wire_body(&product, "peel");
    let (product, ordinal, pc) = unguarded_projection(product, make, read);
    let image = Published::link(product, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    for (ch, rank) in [(0xd7ff, 0xd800), (0xe000, 0xd801)] {
        let Value::Ref(outer) = vm
            .run(make, &[Argument::Scalar(1), Argument::Scalar(ch)], &cancel)
            .unwrap()
        else {
            panic!("expected nested value")
        };
        if cfg!(target_pointer_width = "64") {
            assert_eq!(
                vm.heap.root_slot(outer.root()).unwrap(),
                GcSlot::inline_enum(1, Some(rank)).unwrap()
            );
        }
        // SAFETY: the published outer root is the only owner across collection.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        let Value::Ref(inner) = vm.run(read, &[Argument::Ref(&outer)], &cancel).unwrap() else {
            panic!("expected logical child")
        };
        let slot = vm.heap.root_slot(inner.root()).unwrap();
        // SAFETY: the returned root protects the child in both word sizes.
        unsafe {
            assert_eq!(vm.heap.layout_tag(slot).unwrap(), 1);
            assert_eq!(vm.heap.value_scalars(slot, &mut 0).unwrap(), &[ch]);
        }
    }
    if cfg!(target_pointer_width = "64") {
        assert_eq!(vm.heap.live_bytes(), 0);
        assert_eq!(vm.dedicated.as_ref().unwrap().general_enum_effects, 0);
        // Withhold the proof on a copy to check the uncommitted fallback.
        // The linked constructor must retire its root even with handles.
        let body = vm.view.revision.function(make).unwrap();
        let op = body
            .packed_instructions()
            .find(|op| {
                op.opcode() == Opcode::MakeEnum
                    && matches!(
                        body.aggregate_site(op.extension().bits()),
                        AggregateSite::NestedEnum { .. }
                    )
            })
            .unwrap();
        let [refs, scalars] = body.bank_extents;
        let mut window = Registers {
            refs: &mut vec![GcSlot::NULL; refs],
            scalars: &mut vec![0; scalars],
        };
        let child = GcSlot::inline_enum(0, None).unwrap();
        window.refs[op.a() as usize] = child;
        let mut unproved = op;
        unproved.dispatch = Dispatch::EnumRef;
        assert!(!window.try_make_enum(body, &unproved, true));
        assert_eq!(window.refs[op.a() as usize], child);
        assert!(window.refs[op.c() as usize].is_null());
        assert!(window.try_make_enum(body, &op, true));
        assert_eq!(
            window.refs[op.c() as usize],
            GcSlot::inline_enum(1, Some(0)).unwrap()
        );
        assert!(
            window.refs[body.local_refs..]
                .iter()
                .all(|slot| slot.is_null())
        );
    }
    let Value::Ref(empty) = vm
        .run(make, &[Argument::Scalar(0), Argument::Scalar(0)], &cancel)
        .unwrap()
    else {
        panic!("expected empty outer variant")
    };
    let banks = vm.view.revision.function(ordinal).unwrap().bank_extents;
    vm.with_execution(banks, &cancel, |exec| {
        exec.enter(ordinal, &[Argument::Ref(&empty)]).unwrap();
        let mut origin = FaultOrigin::Instruction;
        assert!(matches!(
            exec.run_loop(&mut origin),
            Err(Fault::WrongEnumVariant {
                expected: 1,
                actual: 2
            })
        ));
        assert_eq!(exec.location(origin).unwrap().pc, pc);
        assert!(exec.scratch.refs[1].is_null());
    });
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn single_struct_variant_keeps_its_ordinal_identity_and_physical_quota() {
    let cancel = CancellationToken::default();
    let product = compile(AGGREGATES);
    let make = wire_body(&product, "lookup");
    let read = wire_body(&product, "unwrap_lookup");
    let (product, ordinal, pc) = unguarded_projection(product, make, read);
    let image = Published::link(product, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
    let Value::Ref(empty) = vm.run(make, &[Argument::Scalar(0)], &cancel).unwrap() else {
        panic!()
    };
    assert!(
        matches!(vm.run(read, &[Argument::Ref(&empty)], &cancel), Ok(Value::Scalar(bits)) if bits == (-2_i64) as u64)
    );
    let Err(error) = vm.run(ordinal, &[Argument::Ref(&empty)], &cancel) else {
        panic!("expected the wrong variant")
    };
    assert!(matches!(
        error.fault,
        Fault::WrongEnumVariant {
            expected: 1,
            actual: 2
        }
    ));
    assert_eq!(error.location.unwrap().pc, pc);
    assert_idle(vm.dedicated.as_deref().unwrap());

    // Unlimited heaps skip the pressure estimate. Use a finite quota for sizing.
    let sizing = GcHeap::with_limit(1024);
    let bytes = sizing.upcoming_tail_bytes(0, 1).unwrap();
    let cap = if cfg!(target_pointer_width = "64") {
        bytes
    } else {
        bytes + sizing.upcoming_tail_bytes(1, 0).unwrap()
    };
    let mut vm = Vm::dedicated(
        image.clone(),
        RuntimeLimits {
            max_heap_bytes: cap,
            ..RuntimeLimits::default()
        },
    );
    let Value::Ref(found) = vm.run(make, &[Argument::Scalar(1)], &cancel).unwrap() else {
        panic!()
    };
    assert_eq!(vm.heap.live_bytes(), cap);
    // The child still allocates, but its enclosing variant needs no
    // general effect when the root itself carries the reference.
    assert_eq!(
        vm.dedicated.as_ref().unwrap().general_enum_effects,
        usize::from(cfg!(target_pointer_width = "32"))
    );
    // SAFETY: only the registered result keeps the child reachable.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run(ordinal, &[Argument::Ref(&found)], &cancel),
        Ok(Value::Scalar(1))
    ));
    assert!(matches!(
        vm.run(read, &[Argument::Ref(&found)], &cancel),
        Ok(Value::Scalar(17))
    ));

    let mut vm = Vm::dedicated(
        image,
        RuntimeLimits {
            max_heap_bytes: bytes - 1,
            ..RuntimeLimits::default()
        },
    );
    assert!(
        matches!(vm.run(make, &[Argument::Scalar(1)], &cancel), Err(error) if matches!(error.fault, Fault::Heap(GcError::LimitExceeded)))
    );
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn recursive_array_payload_preserves_a_cycle_and_mutation_through_the_returned_alias() {
    let cancel = CancellationToken::default();
    let product = compile_with_level("ring.kgr", AGGREGATES, OptLevel::Release);
    let [ring, cut, linked] = ["ring", "cut", "linked"].map(|name| wire_body(&product, name));
    let image = Published::link(product, &cancel).unwrap().revision;
    let mut vm = Vm::dedicated(image, RuntimeLimits::default());
    let Value::Ref(head) = vm.run(ring, &[], &cancel).unwrap() else {
        panic!()
    };
    // SAFETY: the external root is the only path to the array and its back edge.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let Value::Ref(alias) = vm.run(cut, &[Argument::Ref(&head)], &cancel).unwrap() else {
        panic!()
    };
    drop(head);
    // SAFETY: the returned alias must now keep the mutated array alive.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run(linked, &[Argument::Ref(&alias)], &cancel),
        Ok(Value::Scalar(1))
    ));
    let Value::Ref(end) = vm.run(cut, &[Argument::Ref(&alias)], &cancel).unwrap() else {
        panic!()
    };
    assert!(matches!(
        vm.run(linked, &[Argument::Ref(&end)], &cancel),
        Ok(Value::Scalar(0))
    ));
}

#[test]
fn reload_accepts_layout_renumbering_but_rejects_same_size_member_reordering() {
    let cancel = CancellationToken::default();
    const URI: &str = "compact-kernel-aggregates.kgr";
    let product = compile_as(URI, AGGREGATES);
    let make = wire_body(&product, "make");
    let read = wire_body(&product, "read");
    let make = product.function(make).unwrap().identity.clone();
    let read = product.function(read).unwrap().identity.clone();
    let before = Published::link(product, &cancel).unwrap();
    let make = before.bind_named(&make).unwrap();
    let read = before.bind_named(&read).unwrap();
    let shared = Arc::new(SharedProgram::new(before.clone()));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
    let Value::Ref(old_packet) = actor
        .run_named(&make, &[Argument::Scalar(0)], &cancel)
        .unwrap()
    else {
        panic!("expected pre-reload packet");
    };
    let mut draft = compile_draft(URI, AGGREGATES, &cancel);
    let owner = draft.modules[draft.root.index()].identity.clone();
    let layouts = &mut draft.modules[draft.root.index()].structures;
    assert_eq!(layouts.len(), 2);
    layouts.swap(0, 1);
    for body in &mut draft.functions {
        let mut pc = 0;
        while pc < body.words.len() {
            let site = decode_at(&body.words, pc).unwrap();
            pc = site.next_pc;
            let mut operands = site.operands;
            match &mut operands {
                Operands::Construct {
                    layout,
                    variant: None,
                    ..
                }
                | Operands::AggregateRead {
                    layout,
                    member: AggregateMember::Field(_),
                    ..
                } => *layout = 1 - *layout,
                _ => continue,
            }
            rewrite(body, site, operands);
        }
    }
    let next = patch::prepare(&before, &with_operands(&before, draft), &cancel).unwrap();
    shared.publish(next).unwrap();
    let next = shared.committed();
    assert!(matches!(
        actor
            .run_named(&read, &[Argument::Ref(&old_packet)], &cancel)
            .unwrap(),
        Value::Scalar(14_325)
    ));

    // A patch cannot count a second definition as a reference even when
    // the same field types would give the replacement identical storage.
    let reject = |layout| {
        let mut part = Part::new(owner.clone());
        part.module.layouts.push(layout);
        let patch = Patch {
            modules: vec![part],
            ..Patch::default()
        };
        rejected(
            &next,
            &patch,
            Rule::Update,
            "installed layout or new service",
        );
        assert_eq!(shared.snapshot().image_id(), next.revision.image_id());
    };

    for access in [false, true] {
        let mut draft = compile_draft(URI, AGGREGATES, &cancel);
        let packet = draft.modules[draft.root.index()].layouts.iter_mut()
            .find(|item| matches!(&item.shape, Shape::Enumeration { layout, .. } if layout.declaration.name() == Some("Packet")))
            .unwrap();
        if access {
            assert_eq!(packet.access, Visibility::PublicCrate);
            packet.access = Visibility::Public;
        } else if let Shape::Enumeration { units, .. } = &mut packet.shape {
            assert!(units[2]);
            units[2] = false;
        }
        reject(packet.clone());
    }
    let source = AGGREGATES.replace("\r\n", "\n");
    let changed = source.replace(
        "val first: i32,\n    val child: Leaf<i32>,\n    val last: i32",
        "val last: i32,\n    val child: Leaf<i32>,\n    val first: i32",
    );
    assert_ne!(changed, source);
    // Same-size member reordering changes the published layout itself.
    let changed = compile_draft(URI, &changed, &cancel);
    let pair = changed.modules[changed.root.index()]
        .layouts
        .iter()
        .find(|layout| layout.declaration().unwrap().name() == Some("Pair"))
        .unwrap();
    reject(pair.clone());
}

#[test]
fn removing_the_last_construction_keeps_the_closed_layout_installed() {
    let cancel = CancellationToken::default();
    const URI: &str = "compact-kernel-aggregates.kgr";
    let source = AGGREGATES.replace(
        "read(make(0))",
        "val extra: Leaf<u64> = Leaf { value: 9 };\n    val copy = extra.value;\n    read(make(0))",
    );
    let program = compile_as(URI, &source);
    let leaf = program.program().modules[program.program().root.index()].layouts.iter()
        .map(|layout| layout.ty())
        .find(|ty| matches!(ty.kind(), TyKind::Struct(item) if item.declaration.name() == Some("Leaf") && item.arguments == [Ty::builtin(BuiltinType::U64)])).unwrap();
    let before = Published::link(program, &cancel).unwrap();
    let after = patch::edit(&before, URI, &source, AGGREGATES, &cancel);
    assert!(after.next.directory().unwrap().has_layout(&leaf));
}
