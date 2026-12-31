use crate::vm::FaultOrigin;
use std::sync::Arc;

use kagari_bytecode::{
    artifact::{AdmissionMode, admit},
    program::{Origin, PcOrigin, SwitchCase, SwitchTable},
};
use kagari_core_source::include_foundation;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_mir::passes::OptLevel;

use super::{
    Argument, BuiltinType, CallFrame, CancellationToken, CheckedCompilation, Execution, Fault,
    FunctionRef, GcHeap, MirLoweringOptions, Opcode, Operands, Published, ResultSlot, Revision,
    RuntimeLimits, Scratch, SemanticDb, SlotType, SourceFile, SourceSnapshot, StaticCells, Ty,
    Value, VerifiedCompactProgram, Vm, add_body, assert_idle, compact_emit, emit, empty_product,
    function, i32_constant, link_core_fixture, lower_program, parameter, verify, wire,
};

// Use the compiler's existing authored witnesses; the oracle here executes
// their actual compact products instead of asserting only emitted shapes.
const SOURCE: &str =
    include_str!("../../../../kagari-compiler/tests/fixtures/compact-branches.kgr");

pub(super) fn compile(level: OptLevel) -> VerifiedCompactProgram {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new("compact-branches.kgr", SOURCE));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some(
                                "cmp"
                                    | "array"
                                    | "option"
                                    | "default"
                                    | "ops"
                                    | "iter"
                                    | "result"
                                    | "convert"
                                    | "char"
                                    | "str"
                                    | "fmt"
                            )
                        )
                    || module.package().as_str() == "kagari-alloc" && module.path_eq(&["string"]))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            &cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    let mir = lower_program(&input, &options).unwrap();
    let product = compact_emit::emit_with_level(&mir, level, &cancel).unwrap();
    let bytes = wire::encode(&product, &cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap()
}

#[test]
fn empty_source_loop_polls_at_its_zero_offset_back_edge() {
    let product = compile(OptLevel::Release);
    let (id, identity) = function(&product, "empty_loop");
    let code = product.instructions(id).unwrap();
    assert_eq!(code[0].opcode, Opcode::JumpBack);
    assert_eq!(code[0].start_pc, 0);
    let back_edge = code
        .iter()
        .find(|op| op.opcode == Opcode::JumpBack)
        .unwrap();
    assert_eq!(back_edge.operands, Operands::Jump { offset: 0 });
    let back_edge_pc = back_edge.start_pc;
    if !EXECUTION_CANCELLATION {
        return; // The shape is checked above; never execute an uncancellable infinite loop.
    }
    let cancel = CancellationToken::default();
    let image = link_core_fixture(product, &cancel);
    let entry = image.function_ref(&identity).unwrap();
    let mut injected = false;
    let mut observe = |_: &mut GcHeap, _: &mut Scratch, _: CallFrame, opcode| {
        assert_eq!(opcode, Opcode::JumpBack);
        assert!(!injected);
        injected = true;
        cancel.cancel();
    };
    let mut scratch = Scratch::default();
    let Err(error) = (Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image.revision,
        scratch: &mut scratch,
        heap: &mut GcHeap::new(),
        statics: &mut StaticCells::default(),
        limits: RuntimeLimits::default(),
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    })
    .run(entry, &[]) else {
        panic!("empty loop unexpectedly completed");
    };
    assert!(injected);
    assert!(matches!(error.fault, Fault::Cancelled));
    let location = error.location.unwrap();
    assert_eq!(
        (location.body, location.pc),
        (
            image
                .revision
                .code
                .resolved(image.revision.body_index(entry).unwrap())
                .body
                .local(),
            back_edge_pc
        )
    );
    assert_idle(&scratch);
}

#[test]
fn finite_execution_observes_cancellation_only_at_enabled_boundaries() {
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(level);
        let names = [
            "counted",
            "counted_wide",
            "declaring_body",
            "rotated_literal",
        ];
        let identities = names.map(|name| function(&product, name).1);
        let image = link_core_fixture(product, &CancellationToken::default());
        let edge = if level == OptLevel::Release {
            Opcode::ForLoopI32
        } else {
            Opcode::JumpBack
        };
        let wide_edge = if level == OptLevel::Release {
            Opcode::ForLoopI64
        } else {
            Opcode::JumpBack
        };
        let mut cases = vec![
            (0, vec![1, 4], edge, 6, true),
            (1, vec![1, 16], wide_edge, 24, true),
            (2, vec![], Opcode::CallDirect, 42, true),
            (0, vec![1, 2], Opcode::ReturnScalar, 1, false),
            (1, vec![1, 8], Opcode::ReturnScalar, 1, false),
        ];
        if level == OptLevel::Release {
            // Unlike `counted`, this latch's exit reaches Return without a
            // separate backward bytecode transfer through an exit block.
            cases.push((3, vec![5], edge, 10, false));
        }
        for (index, args, boundary, expected, automatic) in cases {
            let entry = image.function_ref(&identities[index]).unwrap();
            let entry_body = image.revision.body_index(entry).unwrap();
            let cancel = CancellationToken::default();
            let mut seen = false;
            let mut observe = |_: &mut GcHeap, _: &mut Scratch, frame: CallFrame, opcode| {
                if frame.body == entry_body && opcode == boundary && !seen {
                    seen = true;
                    cancel.cancel();
                }
            };
            let mut scratch = Scratch::default();
            let mut heap = GcHeap::new();
            heap.set_young_budget(1);
            heap.alloc_leaf(0, &[0]).unwrap();
            let with_ballast = heap.live_bytes();
            assert!(heap.collection_due_for(0));
            let result = Execution {
                actor_data: &mut Default::default(),
                conversion_limits: Default::default(),
                native: None,
                observation: None,
                tasks: None,
                image: &image.revision,
                scratch: &mut scratch,
                heap: &mut heap,
                statics: &mut StaticCells::default(),
                limits: RuntimeLimits::default(),
                cancel: &cancel,
                host: None,
                #[cfg(feature = "debugger")]
                debugger: None,
                before_instruction: Some(&mut observe),
            }
            .run(
                entry,
                &args.into_iter().map(Argument::Scalar).collect::<Vec<_>>(),
            );
            assert!(seen);
            assert_eq!(
                heap.live_bytes(),
                with_ballast,
                "pure execution must not collect"
            );
            assert!(
                cancel.check().is_err(),
                "explicit token checks remain active"
            );
            if automatic && EXECUTION_CANCELLATION {
                let Err(error) = result else {
                    panic!("enabled execution checks must cancel at {boundary:?}");
                };
                assert!(matches!(error.fault, Fault::Cancelled));
                let location = error.location.unwrap();
                assert_eq!(
                    location.body,
                    image.revision.code.resolved(entry_body).body.local()
                );
                assert_eq!(*location.function, identities[index]);
                let body = image.revision.code.body(entry_body).unwrap();
                assert_eq!(body.instruction(location.pc).opcode(), boundary);
            } else {
                match result {
                    Ok(Value::Scalar(value)) => assert_eq!(value, expected),
                    Ok(_) => panic!(
                        "{level:?} {} at {boundary:?}: expected scalar",
                        names[index]
                    ),
                    Err(error) => panic!(
                        "{level:?} {} at {boundary:?}: expected {expected}, got {error:?}",
                        names[index]
                    ),
                }
            }
            assert_idle(&scratch);
        }
    }
}

#[test]
fn declaring_body_calls_its_non_capturing_local_function() {
    let product = compile(OptLevel::None);
    let (outer, identity) = function(&product, "declaring_body");
    let (inner, inner_identity) = function(&product, "inner");
    assert_eq!(
        inner_identity.declaration.parent(),
        Some(&identity.declaration)
    );
    assert!(product.instructions(outer).unwrap().iter().any(|op|
        matches!(op.operands, Operands::CallDirect { target, .. } if target as usize == inner.index())));
    let cancel = CancellationToken::default();
    let image = link_core_fixture(product, &cancel);
    let entry = image.function_ref(&identity).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(42)
    ));
}

#[test]
fn induction_result_used_after_the_tail_is_preserved() {
    let product = compile(OptLevel::Release);
    let (id, identity) = function(&product, "counted_retained");
    let code = product.instructions(id).unwrap();
    assert!(!code.iter().any(|op| op.opcode == Opcode::ForLoopI32));
    assert!(code.iter().any(|op| op.opcode == Opcode::JumpBack));
    let cancel = CancellationToken::default();
    let image = link_core_fixture(product, &cancel);
    let entry = image.function_ref(&identity).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[Argument::Scalar(1), Argument::Scalar(5)], &cancel)
            .unwrap(),
        Value::Scalar(105)
    ));
}

#[test]
fn wide_long_branch_and_wide_call_resume_at_logical_word_boundaries() {
    let cancel = CancellationToken::default();
    let mut program = empty_product("wide-word-pcs");
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let caller = add_body(&mut program, "caller", i32_ty.clone());
    let callee = add_body(&mut program, "callee", i32_ty.clone());
    parameter(&mut program, caller, &bool_ty);
    let body = &mut program.functions[callee];
    body.scalars.resize(257, SlotType::Value(i32_ty.clone()));
    // A three-word latch targets the preceding two-word move. The saved
    // pre-decrement value must be 42, not the initial 44 or final 41.
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 256, imm: 44 });
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 41 });
    emit(body, Opcode::MoveScalar, Operands::Ab { a: 1, b: 256 });
    emit(
        body,
        Opcode::ForLoopNeI32,
        Operands::ForLoop {
            index: 256,
            limit: 0,
            step: -1,
            offset: -2,
        },
    );
    body.debug.origins.push(PcOrigin {
        pc: (body.words.len() - 1) as u32,
        origin: Origin::Synthetic,
    });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });

    let body = &mut program.functions[caller];
    body.scalars.resize(258, SlotType::Value(i32_ty));
    body.scalars[256] = SlotType::Value(bool_ty);
    emit(body, Opcode::MoveScalar, Operands::Ab { a: 256, b: 0 });
    emit(
        body,
        Opcode::JumpIfTrueLong,
        Operands::Branch {
            condition: 256,
            offset: 7,
        },
    );
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 257, imm: -9 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 257 });
    emit(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(257),
            target: callee as u32,
        },
    );
    emit(
        body,
        Opcode::AddI32Imm,
        Operands::AluImm {
            dst: 257,
            lhs: 257,
            imm: -3,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 257 });

    let image = Published::link(verify(program), &cancel).unwrap();
    let linked = image.revision.function(FunctionRef::new(callee)).unwrap();
    let latch = linked.instruction(5);
    assert_eq!(
        (latch.opcode(), latch.branch_target()),
        (Opcode::ForLoopNeI32, 2)
    );
    assert_eq!(linked.instruction(7), latch);
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    for (take, expected) in [(0, -9_i64), (1, 39)] {
        let Value::Scalar(bits) = vm
            .run(FunctionRef::new(caller), &[Argument::Scalar(take)], &cancel)
            .unwrap()
        else {
            panic!("expected signed scalar")
        };
        assert_eq!(bits as i64, expected);
    }
}

#[test]
fn shared_switch_offsets_are_relative_to_each_site_across_wide_words() {
    let cancel = CancellationToken::default();
    let mut program = empty_product("shared-switch");
    let int = Ty::builtin(BuiltinType::I32);
    let entry = add_body(&mut program, "select", int.clone());
    parameter(&mut program, entry, &Ty::builtin(BuiltinType::Bool));
    parameter(&mut program, entry, &int);
    let body = &mut program.functions[entry];
    body.scalars.resize(257, SlotType::Value(int));
    body.switches.push(SwitchTable {
        cases: [(7, 1), (3, 5), (6, 1)]
            .map(|(key, offset)| SwitchCase {
                choice: i32_constant(key),
                offset,
            })
            .into(),
        default: 5,
    });
    // Cross one block with a Wide move and another with the final Wide
    // return. The second block starts with a continuation; the third has no start.
    for index in 0..44 {
        let a = if index == 31 { 256 } else { 2 };
        emit(body, Opcode::MoveScalar, Operands::Ab { a, b: 1 });
    }
    emit(
        body,
        Opcode::JumpIfTrueLong,
        Operands::Branch {
            condition: 0,
            offset: 11,
        },
    );
    for (dst, value) in [(256, 10), (2, 20)] {
        emit(body, Opcode::Switch, Operands::Index { reg: 1, index: 0 });
        emit(body, Opcode::LoadImmI, Operands::Imm { dst, imm: value });
        if dst == 2 {
            // Same four words to the default, but a different number of records.
            emit(body, Opcode::MoveScalar, Operands::Ab { a: 256, b: dst });
            emit(body, Opcode::ReturnScalar, Operands::A { a: dst });
        } else {
            emit(body, Opcode::ReturnScalar, Operands::A { a: dst });
        }
        emit(
            body,
            Opcode::LoadImmI,
            Operands::Imm {
                dst: 256,
                imm: value + 1,
            },
        );
        emit(body, Opcode::ReturnScalar, Operands::A { a: 256 });
    }
    assert_eq!(body.words.len(), 65);
    let entry = FunctionRef::new(entry);
    let product = verify(program);
    let decoded = product.instructions(entry).unwrap().to_vec();
    let staged = Published::link(product, &cancel).unwrap();
    let body = staged.revision.function(entry).unwrap();
    let mut pc = body.entry_pc;
    for op in decoded {
        assert_eq!(body.exec_pc(op.start_pc), pc);
        assert_eq!(body.word_pc(pc), op.start_pc);
        let record = body.record(pc);
        assert_eq!(record.opcode(), op.opcode);
        for word in op.start_pc..op.next_pc {
            assert_eq!(body.instruction(word), *record);
        }
        pc = pc.next();
    }
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    for (second, key, expected) in [
        (0, 7, 10),
        (0, 3, 11),
        (0, 8, 11),
        (1, 7, 20),
        (1, 6, 20),
        (1, 8, 21),
    ] {
        let args = [second, key].map(Argument::Scalar);
        assert!(matches!(vm.run(entry, &args, &cancel), Ok(Value::Scalar(n)) if n == expected));
    }
}

#[test]
fn switch_compare_and_induction_match_the_unfused_program() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile(level);
        let cases: &[(&str, Opcode, &[i64], u64)] = &[
            ("choose", Opcode::Switch, &[7], 11),
            ("choose", Opcode::Switch, &[-2], 22),
            ("choose", Opcode::Switch, &[19], 33),
            ("choose", Opcode::Switch, &[0], 44),
            ("less", Opcode::JumpIfLtI32, &[-8, 2], 1),
            ("less", Opcode::JumpIfLtI32, &[2, 2], 2),
            ("less_small", Opcode::JumpIfLtI32Imm, &[-8], 3),
            ("less_small", Opcode::JumpIfLtI32Imm, &[7], 4),
            ("counted", Opcode::ForLoopI32, &[-2, 3], 0),
            ("counted", Opcode::ForLoopI32, &[3, 3], 3),
            ("rotated", Opcode::ForLoopI32, &[2, 5], 8),
            ("rotated", Opcode::ForLoopI32, &[5, 5], 0),
            ("rotated_literal", Opcode::ForLoopI32, &[4], 47),
            ("rotated_literal", Opcode::ForLoopI32, &[6], 0),
            (
                "counted_wide",
                Opcode::ForLoopI64,
                &[-9, 10],
                (-6_i64) as u64,
            ),
            ("wide_less", Opcode::LtI64, &[i64::MIN, 0], 1),
            ("wide_less", Opcode::LtI64, &[1 << 32, 1], 0),
        ];
        let entries: Vec<_> = cases
            .iter()
            .map(|(name, op, _, _)| {
                let (wire, identity) = function(&product, name);
                let has_op = product
                    .instructions(wire)
                    .unwrap()
                    .iter()
                    .any(|code| code.opcode == *op);
                assert_eq!(
                    has_op,
                    *op == Opcode::LtI64 || level == OptLevel::Release,
                    "{name}: {level:?}"
                );
                identity
            })
            .collect();
        let image = link_core_fixture(product, &cancel);
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        for ((name, _, input, expected), identity) in cases.iter().zip(entries) {
            let slot = image.function_ref(&identity).unwrap();
            let args: Vec<_> = input
                .iter()
                .map(|&bits| Argument::Scalar(bits as u64))
                .collect();
            assert!(
                matches!(vm.run(slot, &args, &cancel).unwrap(), Value::Scalar(bits) if bits == *expected),
                "{name}: {level:?}"
            );
        }
    }
}

fn observe_fault(
    image: &Arc<Revision>,
    function: FunctionRef,
    input: [u64; 2],
    update: Opcode,
    cancel_at: Option<Opcode>,
    index: usize,
) -> (Fault, Opcode, Option<std::ops::Range<u32>>, u64) {
    let cancel = CancellationToken::default();
    let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
    let mut scratch = Scratch::default();
    let mut observe = |_: &mut GcHeap, _: &mut Scratch, _: CallFrame, opcode| {
        if cancel_at == Some(opcode) {
            cancel.cancel();
        }
    };
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    };
    execution
        .enter(function, &input.map(Argument::Scalar))
        .unwrap();
    let mut origin = FaultOrigin::Instruction;
    let Err(fault) = execution.run_loop(&mut origin) else {
        panic!("expected failure at {update}")
    };
    let location = execution.location(origin).unwrap();
    let body = image.function(function).unwrap();
    assert_eq!(
        body.word_pc(execution.scratch.frames.last().unwrap().pc),
        location.pc
    );
    let opcode = body.instruction(location.pc).opcode();
    (
        fault,
        opcode,
        location.source.map(|origin| origin.span),
        execution.scratch.scalars[index],
    )
}

#[test]
fn induction_overflow_keeps_the_index_and_taken_edge_polls_after_the_write() {
    let cancel = CancellationToken::default();
    let mut original_spans = Vec::new();
    let mut edge_spans = Vec::new();
    let optimized = compile(OptLevel::Release);
    let bytes = wire::encode(optimized.program(), &cancel).unwrap();
    let lazy = admit(&bytes, &[], AdmissionMode::Execution, &cancel).unwrap();
    assert!(!lazy.lazy_diagnostics().unwrap().is_materialized());
    for (level, product) in [
        (OptLevel::None, compile(OptLevel::None)),
        (OptLevel::Release, optimized),
        (OptLevel::Release, lazy),
    ] {
        let loops = [
            (
                "counted",
                Opcode::AddI32,
                Opcode::LtI32,
                Opcode::ForLoopI32,
                1,
                i32::MAX as u64,
            ),
            (
                "counted_wide",
                Opcode::AddI64,
                Opcode::LtI64,
                Opcode::ForLoopI64,
                7,
                i64::MAX as u64,
            ),
        ]
        .map(|(name, add, less, fused, step, max)| {
            (function(&product, name).1, add, less, fused, step, max)
        });
        let image = link_core_fixture(product, &cancel);
        for (width, (identity, add, less, fused, step, max)) in loops.into_iter().enumerate() {
            let function = image.function_ref(&identity).unwrap();
            let body = image.revision.function(function).unwrap();
            let (update, overflow_index, committed_index, edge) = if level == OptLevel::Release {
                let site = body
                    .packed_instructions()
                    .find(|code| code.opcode() == fused)
                    .unwrap();
                let index = site.a();
                (fused, index, index, fused)
            } else {
                let add_op = body
                    .packed_instructions()
                    .filter(|code| code.opcode() == add)
                    .nth(1)
                    .unwrap();
                let compare = body
                    .packed_instructions()
                    .find(|code| code.opcode() == less)
                    .unwrap();
                (add, add_op.b(), compare.b(), Opcode::JumpBack)
            };
            let (fault, opcode, source, slot) = observe_fault(
                &image.revision,
                function,
                [max, max],
                update,
                None,
                overflow_index as usize,
            );
            assert!(matches!(fault, Fault::Overflow));
            assert_eq!(slot, max);
            assert_eq!(opcode, update);
            let span = source.expect("checked update has an authored origin");
            if level == OptLevel::None {
                original_spans.push(span.clone());
            } else {
                assert_eq!(span, original_spans[width]);
            }

            if !EXECUTION_CANCELLATION {
                continue;
            }
            let (fault, opcode, source, slot) = observe_fault(
                &image.revision,
                function,
                [1, 30],
                update,
                Some(edge),
                committed_index as usize,
            );
            assert!(matches!(fault, Fault::Cancelled));
            assert_eq!(opcode, edge);
            assert_eq!(slot, 1 + step);
            let edge_span = source.expect("back-edge has an authored origin");
            assert_ne!(span, edge_span);
            if level == OptLevel::None {
                edge_spans.push(edge_span);
            } else {
                assert_eq!(edge_span, edge_spans[width]);
            }
        }
    }
}
