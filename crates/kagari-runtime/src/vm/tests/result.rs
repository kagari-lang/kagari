use std::{ptr, sync::Arc};

use kagari_core_source::include_foundation;
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};

use crate::heap::error_origins::ErrorTrace;

use super::{
    Argument, CallFrame, CancellationToken, CheckedCompilation, CompactProgram, Execution,
    ExecutionError, Fault, GcError, GcHeap, GcSlot, Limits, MirLoweringOptions, Opcode,
    ProgramImage, Scratch, SemanticDb, SharedProgram, SourceFile, SourceSnapshot, StagedProgram,
    TypedRoot, Value, VerifiedCompactProgram, Vm, assert_idle, compact_emit,
    lower_program_with_demands, wire,
};

const RESULT: &str = include_str!("../../../../kagari-compiler/tests/fixtures/compact-result.kgr");
const SOURCE_URI: &str = "compact-result.kgr";

fn compile(source: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(compile_draft(source, cancel), cancel).unwrap()
}

fn compile_draft(source: &str, cancel: &CancellationToken) -> CompactProgram {
    let main = Arc::new(SourceFile::new(SOURCE_URI, source));
    let root = main.id();
    let sources = include_foundation(SourceSnapshot::single_file(main), cancel).unwrap();
    // Match the compact compiler fixture's real foundation dependency closure.
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some(
                                "result"
                                    | "convert"
                                    | "ops"
                                    | "iter"
                                    | "cmp"
                                    | "option"
                                    | "default"
                            )
                        ))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program_with_demands(&input, &MirLoweringOptions::default(), None).unwrap();
    let product = compact_emit::emit(&mir, cancel).unwrap();
    let bytes = wire::encode(&product, cancel).unwrap();
    wire::decode(&bytes, cancel).unwrap()
}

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
        panic!("expected a Result object")
    };
    value
}

fn trace(heap: &GcHeap, slot: GcSlot) -> Option<&Arc<ErrorTrace>> {
    // SAFETY: test callers resolve a root or read a live verified frame slot.
    unsafe { heap.error_trace(slot) }
}

fn run_observed(
    vm: &mut Vm,
    image: &StagedProgram,
    function: &ConcreteFunctionIdentity,
    cancel: &CancellationToken,
    mut observe: impl FnMut(&mut GcHeap, &mut Scratch, CallFrame, Opcode),
) -> Result<Value, ExecutionError> {
    let mut scratch = Scratch::default();
    let value = Execution {
        native: None,
        observation: None,
        tasks: None,
        image: &image.image,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel,
        host: None,
        before_instruction: Some(&mut observe),
    }
    .run(
        image.function_ref(function).unwrap(),
        &[Argument::Scalar(1)],
    );
    assert_idle(&scratch);
    value
}

fn transfer_slots(image: &ProgramImage, frame: CallFrame) -> (usize, usize, usize) {
    let body = image.code.body(frame.body).unwrap();
    let instruction = body.instruction(frame.word_pc());
    assert!(matches!(
        instruction.opcode,
        Opcode::MakeErrResidual | Opcode::ForwardErrOrigin
    ));
    let local = |register| frame.ref_base as usize + register as usize;
    (
        local(instruction.a()),
        local(instruction.b()),
        frame.scalar_base as usize + instruction.c() as usize,
    )
}

fn assert_payload(heap: &GcHeap, result: &TypedRoot, ordinal: u16, payload: u64) {
    let slot = heap.root_slot(&result.root).unwrap();
    // SAFETY: the supplied Result lease belongs to this heap and is live.
    unsafe {
        assert_eq!(heap.layout_tag(slot).unwrap(), ordinal);
        assert_eq!(heap.scalars(slot).unwrap(), [payload]);
    }
}

#[test]
fn authored_try_constructs_both_results_with_the_original_trace() {
    let cancel = CancellationToken::default();
    let product = compile(RESULT, &cancel);
    let propagate = identity(&product, "propagate");
    let origin = identity(&product, "origin");
    let expected_pc = product
        .instructions(FunctionRef::new(
            product
                .program()
                .functions
                .iter()
                .position(|body| body.identity == origin)
                .unwrap(),
        ))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::MakeResultErr)
        .unwrap()
        .start_pc;
    let image = StagedProgram::link(product, &cancel).unwrap();
    let named = image.bind_named(&propagate).unwrap();
    let retired = Arc::downgrade(&image.image.code);
    let shared = Arc::new(SharedProgram::new(image.clone()));
    let mut vm = Vm::actor(shared.clone(), Limits::default());
    let mut first = None::<Arc<ErrorTrace>>;
    let mut pending = None;
    let mut transfers = Vec::new();
    let result = rooted(
        run_observed(
            &mut vm,
            &image,
            &propagate,
            &cancel,
            |heap, scratch, frame, op| {
                if let Some((function, dst, input)) = pending.take() {
                    assert_eq!(frame.body, function);
                    let replacement = scratch.refs[dst];
                    assert_ne!(replacement, input);
                    // SAFETY: the published destination is a live Result<i32> error.
                    unsafe {
                        assert_eq!(heap.layout_tag(replacement).unwrap(), 1);
                        assert_eq!(heap.scalars(replacement).unwrap(), [42]);
                    }
                    assert!(Arc::ptr_eq(
                        trace(heap, replacement).unwrap(),
                        first.as_ref().unwrap()
                    ));
                }
                if matches!(op, Opcode::MakeErrResidual | Opcode::ForwardErrOrigin) {
                    let (dst, original, payload) = transfer_slots(&image.image, frame);
                    let input = scratch.refs[original];
                    let original = trace(heap, input).unwrap();
                    let first = first.get_or_insert_with(|| original.clone());
                    assert!(Arc::ptr_eq(first, original));
                    assert_eq!(scratch.scalars[payload], 42);
                    pending = Some((frame.body, dst, input));
                    transfers.push(op);
                }
            },
        )
        .unwrap(),
    );
    assert_eq!(
        transfers,
        [Opcode::MakeErrResidual, Opcode::ForwardErrOrigin]
    );
    assert!(pending.is_none());
    let first = first.unwrap();
    assert_eq!(first.omitted_frames, 0);
    let expected_version = (image.image.epoch(), image.image.image_id());
    let expected_body = image
        .image
        .function(image.function_ref(&origin).unwrap())
        .unwrap();
    let Some(super::Origin::Source { file, .. }) = expected_body.symbols.origin(expected_pc) else {
        panic!("authored constructor must carry source");
    };
    let expected_fingerprint = expected_body.symbols.document(*file).unwrap().fingerprint;
    assert_payload(&vm.heap, &result, 1, 42);
    let slot = vm.heap.root_slot(&result.root).unwrap();
    assert!(Arc::ptr_eq(trace(&vm.heap, slot).unwrap(), &first));

    let next = shared
        .prepare(&cancel, |_| {
            Ok(compile_draft(
                &RESULT.replace("Err(42)", "Err(77)"),
                &cancel,
            ))
        })
        .unwrap();
    shared.publish(next).unwrap();
    drop(image);
    let good = rooted(
        vm.run_named(&named, &[Argument::Scalar(0)], &cancel)
            .unwrap(),
    );
    assert_payload(&vm.heap, &good, 0, 2);
    assert!(trace(&vm.heap, vm.heap.root_slot(&good.root).unwrap()).is_none());
    assert!(
        retired.upgrade().is_none(),
        "the error trace must not retain retired code"
    );
    // SAFETY: execution is idle; the two external roots hold the results.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.error_trace_count(), 1);
    assert!(Arc::ptr_eq(trace(&vm.heap, slot).unwrap(), &first));
    // Delay the first source lookup until after publication, retirement and sweep.
    let frames = first.frames();
    assert!(ptr::eq(frames, first.frames()));
    assert_eq!(frames.len(), 2);
    assert!(frames.iter().all(|frame| !frame.tail_calls_elided));
    let original = &frames[0];
    assert_eq!(&*original.function, &origin);
    assert_eq!(frames[1].function.declaration.name(), Some("propagate"));
    assert_eq!((original.epoch, original.image_id), expected_version);
    assert_eq!(original.pc, expected_pc);
    let source = original.source.as_ref().unwrap();
    assert!(source.uri.ends_with(SOURCE_URI));
    assert_eq!(source.fingerprint, expected_fingerprint);
    assert_eq!(
        &RESULT[source.span.start as usize..source.span.end as usize],
        "Err(42)"
    );
}

#[test]
fn conversion_preserves_origin_but_rebuilding_and_trapping_select_new_locations() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../../tests/fixtures/execution/authored-result-origin.kgr");
    let product = compile(source, &cancel);
    let [propagated, rebuilt, trap] =
        ["propagated", "rebuilt", "conversion_trap"].map(|name| identity(&product, name));
    let image = StagedProgram::link(product, &cancel).unwrap();
    let mut vm = Vm::dedicated(image.image.clone(), Limits::default());
    for (entry, payload, constructor) in [(propagated, 43, "origin"), (rebuilt, 42, "rebuilt")] {
        let value = rooted(
            vm.run_named(&image.bind_named(&entry).unwrap(), &[], &cancel)
                .unwrap(),
        );
        assert_payload(&vm.heap, &value, 1, payload);
        let slot = vm.heap.root_slot(&value.root).unwrap();
        let frames = trace(&vm.heap, slot).unwrap().frames();
        assert_eq!(frames[0].function().declaration.name(), Some(constructor));
        assert_eq!(frames.last().unwrap().function(), &entry);
    }
    let Err(error) = vm.run_named(&image.bind_named(&trap).unwrap(), &[], &cancel) else {
        panic!("overflow in From must trap");
    };
    assert!(matches!(error.fault, Fault::Overflow));
    assert_eq!(
        error.location.unwrap().function.declaration.name(),
        Some("from")
    );
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn propagation_checks_original_ordinal_and_copies_absence_exactly() {
    let cancel = CancellationToken::default();
    let product = compile(RESULT, &cancel);
    let propagate = identity(&product, "propagate");
    let image = StagedProgram::link(product, &cancel).unwrap();
    let mut vm = Vm::dedicated(image.image.clone(), Limits::default());
    let named = image.bind_named(&propagate).unwrap();
    let ok = rooted(
        vm.run_named(&named, &[Argument::Scalar(0)], &cancel)
            .unwrap(),
    );
    let ok_slot = vm.heap.root_slot(&ok.root).unwrap();
    let transfer = Opcode::MakeErrResidual;
    let Err(error) = run_observed(
        &mut vm,
        &image,
        &propagate,
        &cancel,
        |_heap, scratch, frame, op| {
            if op == transfer {
                let (_, original, _) = transfer_slots(&image.image, frame);
                // Only the source of the first step admits a well-typed Ok.
                scratch.refs[original] = ok_slot;
            }
        },
    ) else {
        panic!("a same-type Ok must fail the dynamic ordinal check")
    };
    assert!(matches!(
        error.fault,
        Fault::WrongEnumVariant {
            expected: 1,
            actual: 0
        }
    ));
    let location = error.location.unwrap();
    let body = image.image.code.body(location.body).unwrap();
    assert_eq!(body.instruction(location.pc).opcode, transfer);
    assert!(trace(&vm.heap, ok_slot).is_none());
    // Model a same-heap Result whose origin is unavailable. Keep it live while
    // both authored constructors propagate the absence of a trace.
    let absent = vm.heap.alloc_leaf(1, &[42]).unwrap();
    // SAFETY: this is the just-allocated canonical Err scalar tail.
    let _lease = unsafe { vm.heap.root(absent) }.unwrap();
    let result = rooted(
        run_observed(
            &mut vm,
            &image,
            &propagate,
            &cancel,
            |_heap, scratch, frame, op| {
                if op == Opcode::MakeErrResidual {
                    let (_, original, _) = transfer_slots(&image.image, frame);
                    scratch.refs[original] = absent;
                }
            },
        )
        .unwrap(),
    );
    assert_payload(&vm.heap, &result, 1, 42);
    assert!(trace(&vm.heap, vm.heap.root_slot(&result.root).unwrap()).is_none());
}

#[test]
fn failed_allocation_and_failed_mark_leave_only_valid_weak_keys_for_the_next_gc() {
    let cancel = CancellationToken::default();
    let product = compile(RESULT, &cancel);
    let origin = identity(&product, "origin");
    let image = StagedProgram::link(product, &cancel).unwrap();
    let mut vm = Vm::dedicated(image.image.clone(), Limits::default());
    let named = image.bind_named(&origin).unwrap();
    let kept = rooted(
        vm.run_named(&named, &[Argument::Scalar(1)], &cancel)
            .unwrap(),
    );
    let orphan = rooted(
        vm.run_named(&named, &[Argument::Scalar(1)], &cancel)
            .unwrap(),
    );
    let old_slot = vm.heap.root_slot(&orphan.root).unwrap();
    let old_trace = Arc::downgrade(trace(&vm.heap, old_slot).unwrap());
    drop(orphan);

    let Err(error) = run_observed(&mut vm, &image, &origin, &cancel, |heap, _, _, op| {
        if op == Opcode::MakeResultErr {
            heap.fail_object_allocation = true;
        }
    }) else {
        panic!("expected construction allocation failure")
    };
    assert!(matches!(
        error.fault,
        Fault::Heap(GcError::AllocationFailure)
    ));
    assert_eq!(vm.heap.error_trace_count(), 2);

    let kept_slot = vm.heap.root_slot(&kept.root).unwrap();
    // SAFETY: the kept lease is still live; the carrier is supplied as a root.
    let carrier = unsafe { vm.heap.alloc(0, &[kept_slot], &[]) }.unwrap();
    vm.heap.fail_mark_growth = true;
    // SAFETY: no VM stack is active; the carrier is freshly allocated here.
    assert_eq!(
        unsafe { vm.heap.collect(&[carrier]) },
        Err(GcError::AllocationFailure)
    );
    assert!(old_trace.upgrade().is_some());
    assert_eq!(vm.heap.error_trace_count(), 2);
    // SAFETY: failed marking freed nothing, and the same carrier is still live.
    unsafe { vm.heap.collect(&[carrier]) }.unwrap();
    assert_eq!(vm.heap.error_trace_count(), 1);
    assert!(old_trace.upgrade().is_none());
    assert!(trace(&vm.heap, kept_slot).is_some());
    let reused = vm.heap.alloc_leaf(1, &[99]).unwrap();
    assert_eq!(reused, old_slot);
    assert!(trace(&vm.heap, reused).is_none());
}
