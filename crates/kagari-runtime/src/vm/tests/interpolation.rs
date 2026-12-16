use crate::vm::FaultOrigin;
use std::sync::Arc;

use kagari_core_source::include_foundation;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_mir::passes::OptLevel;

use crate::heap::storage::StringBuilder;

use super::{
    Argument, BuiltinType, CallFrame, CancellationToken, CheckedCompilation, Execution, Fault,
    FunctionRef, GcError, GcHeap, GcSlot, MirLoweringOptions, Opcode, ProgramImage, RuntimeLimits,
    Scratch, SemanticDb, SourceFile, SourceSnapshot, Ty, TypedRoot, Value, VerifiedCompactProgram,
    Vm, assert_idle, compact_emit, function, link_core_fixture, lower_program_with_demands, wire,
};

const URI: &str = "compact-interpolation.kgr";
const SOURCE: &str =
    include_str!("../../../../kagari-compiler/tests/fixtures/compact-interpolation.kgr");

fn render(level: OptLevel) -> (Arc<ProgramImage>, FunctionRef) {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(URI, SOURCE));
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
                                "fmt"
                                    | "array"
                                    | "option"
                                    | "default"
                                    | "ops"
                                    | "iter"
                                    | "cmp"
                                    | "result"
                                    | "convert"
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
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    let product = compact_emit::emit_with_level(&mir, level, &cancel).unwrap();
    let bytes = wire::encode(&product, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let (_, render) = function(&verified, "render");
    let image = link_core_fixture(verified, &cancel);
    let slot = image.function_ref(&render).unwrap();
    (image.image, slot)
}

pub(super) fn root_string(vm: &mut Vm, text: &str) -> TypedRoot {
    let mut builder = StringBuilder::new(u32::try_from(text.len()).unwrap()).unwrap();
    builder.push(text);
    let slot = vm.heap.finish_string(builder).unwrap();
    // SAFETY: heap allocation is live and no operation has collected.
    let root = unsafe { vm.heap.root(slot) }.unwrap();
    TypedRoot {
        ty: Ty::builtin(BuiltinType::String),
        root,
    }
}

fn join_phase(image: &ProgramImage, render: FunctionRef) -> (Opcode, usize, usize, usize, usize) {
    let body = image.function(render).unwrap();
    let op = body
        .packed_instructions()
        .find(|op| matches!(op.opcode(), Opcode::StrConcatN | Opcode::MakeArrayRef))
        .expect("render has a join phase");
    let (dst, array) = if op.opcode() == Opcode::StrConcatN {
        (op.a(), op.c())
    } else {
        let join = body
            .packed_instructions()
            .find(|op| op.opcode() == Opcode::StringPartsJoin)
            .unwrap();
        assert_eq!(op.a(), join.b());
        (join.a(), op.a())
    };
    (
        op.opcode(),
        dst as usize,
        array as usize,
        op.b() as usize,
        op.extension().bits() as usize,
    )
}

#[test]
fn authored_interpolation_roots_the_exact_parts_before_the_join_and_cleans_up_after_failure() {
    let cancel = CancellationToken::default();
    // A multibyte scalar straddles the join copy boundary.
    let left = "a".repeat(4094) + "🦀";
    for level in [OptLevel::None, OptLevel::Release] {
        let (image, render) = render(level);
        let (construct, dst, array, outgoing, count) = join_phase(&image, render);
        assert_eq!(
            construct,
            if level == OptLevel::Release {
                Opcode::StrConcatN
            } else {
                Opcode::MakeArrayRef
            }
        );
        let join = if construct == Opcode::StrConcatN {
            construct
        } else {
            Opcode::StringPartsJoin
        };
        let expected = ["«", left.as_str(), "|", "κ", "|", left.as_str(), "»"];
        assert_eq!(count, expected.len());
        let body = image.function(render).unwrap();
        for fail_mark in [false, true] {
            let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
            let left_arg = root_string(&mut vm, &left);
            let right_arg = root_string(&mut vm, "κ");
            let inputs = [&left_arg, &right_arg].map(|arg| vm.heap.root_slot(&arg.root).unwrap());
            let mut scratch = Scratch::default();
            let mut pending = None;
            let mut prev_dst = GcSlot::NULL;
            let mut seen_display = 0;
            let mut observe = |heap: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, opcode| {
                if opcode == Opcode::DisplayString {
                    seen_display += 1;
                }
                if opcode == construct {
                    // The pre-array poll sees no pressure; the next join poll
                    // must see the completed array, now the owner of its edges.
                    heap.collect_after_next_allocation();
                    heap.fail_mark_growth = fail_mark;
                    pending = Some(scratch.refs[outgoing..outgoing + count].to_vec());
                }
                if opcode == join {
                    prev_dst = scratch.refs[dst];
                }
            };
            let mut execution = Execution {
                conversion_limits: Default::default(),
                native: None,
                observation: None,
                tasks: None,
                image: &image,
                scratch: &mut scratch,
                heap: &mut vm.heap,
                statics: &mut vm.statics,
                limits: vm.limits,
                cancel: &cancel,
                host: None,
                before_instruction: Some(&mut observe),
            };
            execution
                .enter(
                    render,
                    &[Argument::Ref(&left_arg), Argument::Ref(&right_arg)],
                )
                .unwrap();
            let result = execution.run_loop(&mut FaultOrigin::Instruction);
            let location = execution.location(FaultOrigin::Instruction).unwrap();
            let array = execution.scratch.refs[array];
            let dst = execution.scratch.refs[dst];
            assert!(
                execution.scratch.refs[body.local_refs..]
                    .iter()
                    .all(|slot| slot.is_null())
            );
            assert!(!execution.heap.fail_mark_growth);
            // SAFETY: the pending array is still rooted in its live VM local.
            let parts = unsafe { execution.heap.refs(array) }.unwrap();
            let parts_and_text: Vec<_> = parts
                .iter()
                .map(|&part| {
                    // SAFETY: the live array owns every edge; no poll occurs here.
                    unsafe { execution.heap.string(part) }.unwrap().to_owned()
                })
                .collect();
            let part_slots = parts.to_vec();
            drop(execution);
            assert_idle(&scratch);
            assert_eq!(seen_display, 3);
            assert_eq!(pending.unwrap(), part_slots);
            assert_eq!(parts_and_text, expected);
            assert_eq!(
                [part_slots[1], part_slots[3], part_slots[5]],
                [inputs[0], inputs[1], inputs[0]],
                "DisplayString reuses the corresponding immutable input"
            );
            if fail_mark {
                assert!(matches!(
                    result,
                    Err(Fault::Heap(GcError::AllocationFailure))
                ));
                assert_eq!(dst, prev_dst, "failed join must not commit its result");
                assert_eq!(body.instruction(location.pc).opcode(), join);
                let span = location.source.unwrap().span;
                assert_eq!(
                    &SOURCE[span.start as usize..span.end as usize],
                    "\"«{left}|{right}|{left}»\""
                );
                // SAFETY: the frame was cleared; only explicit external roots remain.
                unsafe { vm.heap.collect(&[]) }.unwrap();
            } else {
                let Value::Ref(value) = result.unwrap() else {
                    panic!("expected String output")
                };
                let output = vm.heap.root_slot(&value.root).unwrap();
                // SAFETY: the returned String has an external root.
                assert_eq!(
                    unsafe { vm.heap.string(output) }.unwrap(),
                    expected.concat()
                );
            }
        }
    }
}

#[test]
fn formatter_poll_and_limit_precede_the_join() {
    for level in [OptLevel::None, OptLevel::Release] {
        let (image, render) = render(level);
        let (construct, ..) = join_phase(&image, render);
        let body = image.function(render).unwrap();
        // Display validates the limit, polls and aliases the input even
        // for short strings. Interrupt the join separately after formatting.
        let join = if construct == Opcode::StrConcatN {
            construct
        } else {
            Opcode::StringPartsJoin
        };
        for (bytes, interrupt) in [
            (4095, Some(Opcode::DisplayString)),
            (4096, Some(join)),
            (1_048_576, None),
            (1_048_577, Some(Opcode::DisplayString)),
        ] {
            let cancel = CancellationToken::default();
            let mut vm = Vm::dedicated(image.clone(), RuntimeLimits::default());
            let text = "x".repeat(bytes - 2) + "é";
            let left = root_string(&mut vm, &text);
            let right = root_string(&mut vm, "");
            let mut scratch = Scratch::default();
            let mut observe = |_: &mut GcHeap, _: &mut Scratch, _: CallFrame, opcode| {
                if Some(opcode) == interrupt {
                    cancel.cancel();
                }
            };
            let result = Execution {
                conversion_limits: Default::default(),
                native: None,
                observation: None,
                tasks: None,
                image: &image,
                scratch: &mut scratch,
                heap: &mut vm.heap,
                statics: &mut vm.statics,
                limits: vm.limits,
                cancel: &cancel,
                host: None,
                before_instruction: Some(&mut observe),
            }
            .run(render, &[Argument::Ref(&left), Argument::Ref(&right)]);
            assert_idle(&scratch);
            assert_eq!(cancel.check().is_err(), interrupt.is_some());
            if interrupt.is_none() || !EXECUTION_CANCELLATION && bytes <= 1_048_576 {
                let Value::Ref(value) = result.unwrap() else {
                    panic!("expected String output")
                };
                let output = vm.heap.root_slot(&value.root).unwrap();
                // SAFETY: the returned String has an external root.
                assert_eq!(
                    unsafe { vm.heap.string(output) }.unwrap(),
                    format!("«{text}||{text}»")
                );
            } else {
                let Err(error) = result else {
                    panic!("formatter or join must fail")
                };
                assert!(match bytes {
                    1_048_577 => matches!(error.fault, Fault::StringFormatLimit),
                    _ => matches!(error.fault, Fault::Cancelled),
                });
                let pc = error.location.unwrap().pc;
                assert_eq!(Some(body.instruction(pc).opcode()), interrupt);
            }
        }
    }
}
