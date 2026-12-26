use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{Origin, PcOrigin},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, read::Dispatch},
};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, heap::ArrayKind, ids::FunctionRef};
use kagari_types::arithmetic::OverflowPolicy;

use super::advance;
use crate::{
    code::{
        ExecPc, StagedProgram,
        tests::{authored, calling_product, emit, i32_constant, verify},
    },
    heap::{GcError, GcHeap, GcSlot, arrays::ArrayInit},
    vm::{RuntimeLimits, Value, Vm, scratch::Registers, tests::function},
};

#[test]
fn wide_update_stops_at_the_poll_or_first_uncommitted_record() {
    let mut program = calling_product(i32_constant(i32::MIN + 3), false);
    let helper = &mut program.functions[1];
    helper.words.clear();
    helper.debug.origins.clear();
    helper.scalars.resize(257, helper.scalars[0].clone());
    emit(
        helper,
        Opcode::LoadConstWide,
        Operands::Index { reg: 256, index: 0 },
    );
    let update = helper.words.len();
    emit(
        helper,
        Opcode::AddI32Imm,
        Operands::AluImm {
            dst: 256,
            lhs: 256,
            imm: -2,
        },
    );
    let back = helper.words.len();
    emit(
        helper,
        Opcode::JumpBack,
        Operands::Jump {
            offset: update as i64 - back as i64,
        },
    );

    let image = StagedProgram::link(verify(program), &CancellationToken::default()).unwrap();
    let body = image.image.function(FunctionRef::new(1)).unwrap();
    let mut heap = GcHeap::new();
    let mut registers = Registers {
        scalars: &mut [0; 257],
        refs: &mut [],
    };
    let start = body.suffix(body.entry_pc);
    // SAFETY: the verified helper has no inputs or managed values. Its
    // complete bank and selected body stay live for both calls.
    let mut rest = unsafe { advance(body, start, &mut registers, &mut heap, false) };
    if EXECUTION_CANCELLATION {
        assert_eq!(body.word_pc(body.position(rest)), back);
        assert_eq!(registers.scalars[256], (i32::MIN + 1) as u64);
        // SAFETY: emulate a successful poll and take its exact verified
        // edge. The frame and the loans are unchanged.
        let target = ExecPc::branch(&rest[0]);
        rest = unsafe { advance(body, body.suffix(target), &mut registers, &mut heap, false) };
    }
    assert_eq!(body.word_pc(body.position(rest)), update);
    assert_eq!(registers.scalars[256], (i32::MIN + 1) as u64);
    assert_eq!(registers.scalars[0], 0);
}

#[test]
fn counted_step_returns_before_a_polling_update_or_overflow() {
    let mut program = calling_product(i32_constant(i32::MIN + 3), false);
    let helper = &mut program.functions[1];
    helper.words.clear();
    helper.debug.origins.clear();
    helper.scalars.resize(3, helper.scalars[0].clone());
    emit(
        helper,
        Opcode::LoadConst,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(helper, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 0 });
    emit(helper, Opcode::MoveScalar, Operands::Ab { a: 2, b: 0 });
    let update = helper.words.len();
    emit(
        helper,
        Opcode::ForLoopI32,
        Operands::ForLoop {
            index: 0,
            limit: 1,
            step: -2,
            offset: -1,
        },
    );
    helper.debug.origins.push(PcOrigin {
        pc: (helper.words.len() - 1) as u32,
        origin: Origin::Synthetic,
    });
    emit(helper, Opcode::ReturnScalar, Operands::A { a: 0 });

    let cancel = CancellationToken::default();
    let image = StagedProgram::link(verify(program.clone()), &cancel).unwrap();
    let body = image.image.function(FunctionRef::new(1)).unwrap();
    let mut heap = GcHeap::new();
    let mut registers = Registers {
        scalars: &mut [0; 3],
        refs: &mut [],
    };
    let start = body.suffix(body.entry_pc);
    // SAFETY: verified, input-free helper with its full scalar window.
    let rest = unsafe { advance(body, start, &mut registers, &mut heap, false) };
    assert_eq!(body.word_pc(body.position(rest)), update);
    // A taken edge can require a poll after the write. In that build
    // Rust owns the entire update. Otherwise the second update overflows.
    let expected = if EXECUTION_CANCELLATION {
        i32::MIN + 3
    } else {
        i32::MIN + 1
    } as u64;
    assert_eq!(registers.scalars, &[expected, 0, expected]);

    // The same uncommitted record must be retried exactly once in Rust.
    // The second step wraps to MAX and falls through instead of looping.
    program.overflow = OverflowPolicy::Wrapping;
    let image = StagedProgram::link(verify(program), &cancel).unwrap();
    let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
    assert!(matches!(
        vm.run(FunctionRef::new(1), &[], &cancel),
        Ok(Value::Scalar(bits)) if bits == i32::MAX as u64
    ));
}

#[test]
fn signed_remainder_and_product_stop_before_an_overlapping_overflow() {
    let mut program = calling_product(i32_constant(-65539), false);
    let helper = &mut program.functions[1];
    helper.words.clear();
    helper.debug.origins.clear();
    helper.scalars.resize(2, helper.scalars[0].clone());
    emit(
        helper,
        Opcode::LoadConst,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(
        helper,
        Opcode::RemI32Imm,
        Operands::AluImm {
            dst: 1,
            lhs: 0,
            imm: -65536,
        },
    );
    emit(
        helper,
        Opcode::MulI32Imm,
        Operands::AluImm {
            dst: 1,
            lhs: 1,
            imm: -7,
        },
    );
    emit(helper, Opcode::MulI32, Operands::Abc { a: 0, b: 0, c: 1 });
    let product = helper.words.len();
    emit(helper, Opcode::MulI32, Operands::Abc { a: 0, b: 0, c: 0 });
    emit(helper, Opcode::ReturnScalar, Operands::A { a: 0 });

    let cancel = CancellationToken::default();
    let image = StagedProgram::link(verify(program), &cancel).unwrap();
    let body = image.image.function(FunctionRef::new(1)).unwrap();
    let mut heap = GcHeap::new();
    let mut registers = Registers {
        scalars: &mut [0; 2],
        refs: &mut [],
    };
    let start = body.suffix(body.entry_pc);
    // SAFETY: the input-free helper has its entire verified scalar bank.
    let rest = unsafe { advance(body, start, &mut registers, &mut heap, false) };
    assert_eq!(body.word_pc(body.position(rest)), product);
    assert_eq!(registers.scalars, &[(-65539_i64 * 21) as u64, 21]);
}

#[test]
fn managed_stores_stop_before_retention_or_new_barrier_work() {
    let cancel = CancellationToken::default();
    let product = verify(authored(
        "compact-kernel-host-segment.kgr",
        include_str!("../../../../tests/fixtures/compact-kernel-host-segment.kgr"),
        &cancel,
    ));
    let (entry, _) = function(&product, "publish");
    let image = StagedProgram::link(product, &cancel).unwrap();
    let body = image.image.function(entry).unwrap();

    // The large receiver already has a record for its final card. The
    // write to slot zero must still stop before committing on a clean card.
    for (needs_host_checks, old, count) in [
        (true, false, 1),
        (false, false, 1),
        (false, true, 1),
        (false, true, 129),
    ] {
        let mut heap = GcHeap::new();
        let empty = |heap: &mut GcHeap| {
            heap.alloc_array(ArrayKind::I32, 0, |_, _| Ok::<_, GcError>(()))
                .unwrap()
        };
        let original = empty(&mut heap);
        // SAFETY: both parents retain the original value. The segment has
        // complete banks and cannot collect or reenter. No observer runs.
        unsafe {
            let entries = heap
                .init_array(ArrayInit::RepeatRef(original, count), |_, _| {
                    Ok::<_, GcError>(())
                })
                .unwrap();
            let holder = heap
                .alloc_struct(image.image.epoch(), &[original], &[0])
                .unwrap();
            if old {
                heap.collect(&[holder, entries]).unwrap();
                if count > 1 {
                    heap.array_set_ref(entries, 128, original).unwrap();
                }
            }
            let next = empty(&mut heap);
            let [refs, scalars] = body.bank_extents;
            let mut registers = Registers {
                refs: &mut vec![GcSlot::NULL; refs],
                scalars: &mut vec![0; scalars],
            };
            registers.refs[..3].copy_from_slice(&[holder, entries, next]);
            let start = body.suffix(body.entry_pc);
            let mut rest = advance(body, start, &mut registers, &mut heap, needs_host_checks);
            assert_eq!(heap.scalars(holder).unwrap(), &[1]);
            if needs_host_checks || old {
                assert_eq!(rest[0].opcode(), Opcode::ArraySetRef);
                assert_eq!(heap.array_ref(entries, 0).unwrap(), original);
                heap.array_set_ref(entries, 0, next).unwrap();
                rest = advance(
                    body,
                    &rest[1..],
                    &mut registers,
                    &mut heap,
                    needs_host_checks,
                );
                assert_eq!(rest[0].opcode(), Opcode::SetStructFieldRef);
                assert_eq!(heap.refs(holder).unwrap(), &[original]);
                heap.set_ref(holder, 0, next).unwrap();
            } else {
                assert_eq!(rest[0].opcode(), Opcode::ReturnUnit);
            }
            assert_eq!(heap.array_ref(entries, 0).unwrap(), next);
            assert_eq!(heap.refs(holder).unwrap(), &[next]);
            if old {
                let child = empty(&mut heap);
                registers.refs[..3].copy_from_slice(&[holder, entries, child]);
                let rest = advance(body, start, &mut registers, &mut heap, false);
                assert_eq!(rest[0].opcode(), Opcode::ReturnUnit);
                assert_eq!(heap.scalars(holder).unwrap(), &[2]);
                heap.collect(&[entries, holder]).unwrap();
                assert_eq!(heap.array_ref(entries, 0).unwrap(), child);
                assert_eq!(heap.refs(holder).unwrap(), &[child]);
            }
        }
    }
}

fn enum_program(cancel: &CancellationToken) -> VerifiedCompactProgram {
    verify(authored(
        "compact-kernel-enum-segment.kgr",
        include_str!("../../../../tests/fixtures/compact-kernel-enum-segment.kgr"),
        cancel,
    ))
}

#[test]
fn packed_array_segment_commits_the_store_only_after_the_checked_read() {
    let cancel = CancellationToken::default();
    let product = enum_program(&cancel);
    let [phase, flag, rune, layers] =
        ["phase", "flag", "rune", "layers"].map(|name| function(&product, name).0);
    let image = StagedProgram::link(product, &cancel).unwrap();

    // Independent physical oracles. In Sample, the payload interval falls
    // between two empty variants. The last code is outside the interval.
    let slot = |tag, payload| GcSlot::inline_enum(tag, payload).unwrap();
    let missing = (1, slot(0, None));
    let zero = (2, slot(1, Some(0)));
    let expired = slot(2, None);
    let phases = [missing, (2, slot(1, None))];
    let flags = [missing, zero, (3, slot(1, Some(1))), (4, expired)];
    let runes = [
        missing,
        zero,
        (0x110001, slot(1, Some(char::MAX as u64))),
        (0x110002, expired),
    ];
    // Sample::Value(U+D7FF) and Sample::Value(U+E000) are adjacent
    // ranks in the child's domain. Neither rank is itself a valid char.
    let nested = [
        missing,
        zero,
        (0xd802, slot(1, Some(0xd800))),
        (0xd803, slot(1, Some(0xd801))),
        (0x10f804, expired),
    ];
    for (entry, kind, states) in [
        (phase, ArrayKind::U8, phases.as_slice()),
        (flag, ArrayKind::U8, flags.as_slice()),
        (rune, ArrayKind::U32, runes.as_slice()),
        (layers, ArrayKind::U32, nested.as_slice()),
    ] {
        let body = image.image.function(entry).unwrap();
        let start = body.suffix(body.entry_pc);
        let probe = |i: usize, indices: [u64; 2], host: bool, stop: Opcode| {
            let (old, previous) = states[i];
            let (new, next) = states[(i + 1) % states.len()];
            let mut heap = GcHeap::new();
            let mut literal = |kind, codes: [u64; 2]| {
                // SAFETY: occupied codes of the exact linked type. No
                // collection intervenes before inspection.
                unsafe {
                    heap.init_array(
                        ArrayInit::Scalars(kind, &codes),
                        |_, _| Ok::<_, GcError>(()),
                    )
                }
                .unwrap()
            };
            let array = literal(kind, [new, old]);
            let [refs, scalars] = body.bank_extents;
            let mut registers = Registers {
                refs: &mut vec![GcSlot::NULL; refs],
                scalars: &mut vec![0; scalars],
            };
            // The flag body uses two byte arrays with different codecs.
            // Its first access must index the second layout, then the first.
            let other = (entry == flag).then(|| literal(ArrayKind::U8, [2, 1]));
            if let Some(phases) = other {
                registers.refs[..3].copy_from_slice(&[phases, array, next]);
            } else {
                registers.refs[..2].copy_from_slice(&[array, next]);
            }
            registers.scalars[..2].copy_from_slice(&indices);
            // SAFETY: complete verified banks with the live array and an
            // immediate replacement. No Host handles are actually present.
            let rest = unsafe { advance(body, start, &mut registers, &mut heap, host) };
            let at = start.iter().position(|op| op.opcode() == stop).unwrap();
            assert_eq!(body.position(rest), body.position(&start[at..]));
            let committed = stop == Opcode::ReturnRef;
            if committed {
                assert_eq!(registers.refs[rest[0].a() as usize], previous);
            }
            // SAFETY: the noncollecting segment preserves the array.
            unsafe {
                assert_eq!(heap.array_scalar(array, 0).unwrap(), new);
                assert_eq!(
                    heap.array_scalar(array, 1).unwrap(),
                    if committed { new } else { old }
                );
                if let Some(phases) = other {
                    assert_eq!(heap.array_scalar(phases, 1).unwrap(), 2);
                }
            }
        };
        for i in 0..states.len() {
            probe(i, [1, 1], false, Opcode::ReturnRef);
        }
        if entry == rune {
            let wide = (1 << 32) + 1;
            probe(2, [1, 1], true, Opcode::ArraySetRef);
            probe(2, [wide, 1], false, Opcode::ArrayGetRef);
            probe(2, [1, wide], false, Opcode::ArraySetRef);
        }
    }
}

#[test]
fn nested_segment_retires_only_committed_roots_and_projects_dense_ranks() {
    let cancel = CancellationToken::default();
    let product = enum_program(&cancel);
    let [make, peel] = ["nest", "peel"].map(|name| function(&product, name).0);
    let image = StagedProgram::link(product, &cancel).unwrap();
    let mut heap = GcHeap::new();
    let slot = |tag, payload| GcSlot::inline_enum(tag, payload).unwrap();
    // Sample::Value surrounds the child with two empty variants. The
    // trailing child tag also moves down by the surrogate gap.
    let states = [
        (slot(0, None), 0),
        (slot(1, Some(0xd7ff)), 0xd800),
        (slot(1, Some(0xe000)), 0xd801),
        (slot(2, None), 0x10f801),
    ];
    for entry in [make, peel] {
        let body = image.image.function(entry).unwrap();
        let [refs, scalars] = body.bank_extents;
        let mut regs = Registers {
            refs: &mut vec![GcSlot::NULL; refs],
            scalars: &mut vec![0; scalars],
        };
        let start = body.suffix(body.entry_pc);
        let at = start
            .iter()
            .position(|op| match op.dispatch {
                Dispatch::EnumRef => entry == make,
                Dispatch::Word(Opcode::GetEnumPayloadRef) => entry == peel,
                _ => false,
            })
            .unwrap();
        let start = &start[at..];
        let src = start[0].a() as usize;
        // Enter directly at the constructor with Host checks pending, or
        // at the projection with a legal but mismatched outer variant.
        regs.refs[src] = slot(0, None);
        let before = regs.refs.to_vec();
        // SAFETY: complete banks with the only live operand initialized
        // to an immediate of its verified input type. No observers.
        let rest = unsafe { advance(body, start, &mut regs, &mut heap, entry == make) };
        assert_eq!(body.position(rest), body.position(start));
        assert_eq!(regs.refs, before.as_slice());
        for (child, rank) in states {
            let outer = slot(1, Some(rank));
            let (input, expected) = if entry == make {
                (child, outer)
            } else {
                (outer, child)
            };
            regs.refs[src] = input;
            // SAFETY: same banks, now with a matching immediate. There
            // are no actual Host handles or other live inputs.
            let rest = unsafe { advance(body, start, &mut regs, &mut heap, false) };
            assert_eq!(rest[0].opcode(), Opcode::ReturnRef);
            assert_eq!(regs.refs[rest[0].a() as usize], expected);
            if entry == make {
                assert_eq!(&regs.refs[body.local_refs..], &[GcSlot::NULL]);
            }
        }
    }
}

#[test]
fn enum_immediates_preserve_signedness_and_direct_publication_retires_the_root() {
    let cancel = CancellationToken::default();
    let product = enum_program(&cancel);
    let [empty, signed, unsigned, direct] =
        ["empty", "signed", "unsigned", "direct"].map(|name| function(&product, name).0);
    let image = StagedProgram::link(product, &cancel).unwrap();
    let mut heap = GcHeap::new();

    for (entry, tag, payload) in [
        (empty, 2, None),
        (signed, 1, Some(i32::MIN as u64)),
        (unsigned, 1, Some(u64::from(u32::MAX))),
    ] {
        let body = image.image.function(entry).unwrap();
        let [refs, scalars] = body.bank_extents;
        let mut registers = Registers {
            refs: &mut vec![GcSlot::NULL; refs],
            scalars: &mut vec![0; scalars],
        };
        if let Some(bits) = payload {
            registers.scalars[0] = bits;
        }
        let start = body.suffix(body.entry_pc);
        // SAFETY: complete verified banks, canonical inputs, no observers.
        // Even with Host checks enabled these variants have no edges.
        let rest = unsafe { advance(body, start, &mut registers, &mut heap, true) };
        assert_eq!(rest[0].opcode(), Opcode::ReturnRef);
        assert_eq!(
            registers.refs[rest[0].a() as usize],
            GcSlot::inline_enum(tag, payload).unwrap()
        );
    }

    let body = image.image.function(direct).unwrap();
    let [refs, scalars] = body.bank_extents;
    let mut registers = Registers {
        refs: &mut vec![GcSlot::NULL; refs],
        scalars: &mut vec![0; scalars],
    };
    let edge = heap
        .alloc_array(ArrayKind::I32, 0, |_, _| Ok::<_, GcError>(()))
        .unwrap();
    registers.refs[0] = edge;
    let start = body.suffix(body.entry_pc);
    // SAFETY: the verified input is live throughout both noncollecting
    // calls. Force a Host exit first, with no actual proxies or observers.
    let stopped = unsafe { advance(body, start, &mut registers, &mut heap, true) };
    assert_eq!(stopped[0].opcode(), Opcode::MakeEnum);
    assert_eq!(&registers.refs[body.local_refs..], &[edge]);
    // SAFETY: resume the same uncommitted operation with the original banks.
    let rest = unsafe { advance(body, stopped, &mut registers, &mut heap, false) };
    assert_eq!(rest[0].opcode(), Opcode::ReturnRef);
    assert_eq!(registers.refs[rest[0].a() as usize], edge);
    assert_eq!(&registers.refs[body.local_refs..], &[GcSlot::NULL]);
}
