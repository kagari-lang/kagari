use crate::code::tests::patch;
use std::{cell::Cell, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::project,
    program::{CompactProgram, contract::BodyRole},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    abi::{
        native_call::{JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK},
        representation::{SlotType, ValueType},
    },
    ids::FunctionRef,
    jit::{
        JIT_STATUS_TAIL, JitBody, JitEntry, JitEntryFn, JitImage, JitTargets, JitVmCtx, LeafExport,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    code::{
        Bindings, BodyIndex, Published, Selection,
        tests::{add_body, emit, empty_product, verify},
    },
    compact::jit::{JitMode, JitPreparation, JitPreparationConfig, JitPreparationError},
    heap::GcSlot,
    vm::{
        Argument, CallFrame, Fault, FaultOrigin, ResultOwner, RuntimeLimits, SharedProgram, Value,
        Vm,
    },
};

use super::{SHIM_STACK_BYTES, StaticCode, assert_vm_idle, parameter};

const CALLER: usize = 0;
const EXACT_HELPER: usize = 1;
const CURRENT_CALLER: usize = 2;
const EXACT_PC: usize = 3;
const BASE_RETURN_PC: usize = 6;
const TAIL_PC: usize = 9;
const TAIL_RETURN_PC: usize = 11;
const CURRENT_RETURN_PC: usize = 2;
const MATCH_INPUT: i32 = 37;
const NO_RESULT: u64 = 0xfeed;

// v1: if exact_eq(value, 37) { return select(0) }; return false.
// v2: return value == 0. Restarting v1 instead of calling v2 returns false.
const OLD_CODE: [(Opcode, Operands); 10] = [
    (
        Opcode::LoadImmI,
        Operands::Imm {
            dst: 1,
            imm: MATCH_INPUT,
        },
    ),
    (Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 }),
    (Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 1 }),
    (
        Opcode::CallHelper,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 3,
            result: ResultSlot::Scalar(2),
            target: EXACT_HELPER as u32,
        },
    ),
    (
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 2,
            offset: 2,
        },
    ),
    (Opcode::ReturnScalar, Operands::A { a: 2 }),
    (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 0 }),
    (Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 1 }),
    (
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 3,
            result: ResultSlot::Scalar(2),
            target: CALLER as u32,
        },
    ),
    (Opcode::ReturnScalar, Operands::A { a: 2 }),
];

const CURRENT_CODE: [(Opcode, Operands); 3] = [
    (Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 0 }),
    (Opcode::EqI32, Operands::Abc { a: 2, b: 0, c: 1 }),
    (Opcode::ReturnScalar, Operands::A { a: 2 }),
];

thread_local! {
    static EXACT_CALL: Cell<Option<(i32, u64)>> = const { Cell::new(None) };
    static DIRECT_CALL: Cell<Option<(i32, u64)>> = const { Cell::new(None) };
}

struct RetainedCallShim {
    old: JitBody,
    current: JitBody,
    current_stack_bytes: usize,
    general_stack_bytes: usize,
}

// SAFETY: The shim checks the verified caller's exact instruction sequence and
// scalar ABI before installing either statically linked entry.
unsafe impl JitPreparation for RetainedCallShim {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _targets: JitTargets,
        _cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let invalid = || JitPreparationError::Compile("unexpected retained-call fixture".into());
        let (index, entry, stack_bytes, retained, body): (_, JitEntryFn, _, _, _) =
            if bodies.get(CALLER).and_then(Option::as_ref) == Some(&self.old) {
                (CALLER, retained_select, SHIM_STACK_BYTES, true, &self.old)
            } else if bodies.get(CURRENT_CALLER).and_then(Option::as_ref) == Some(&self.current) {
                (
                    CURRENT_CALLER,
                    current_select,
                    self.current_stack_bytes,
                    false,
                    &self.current,
                )
            } else {
                return Err(invalid());
            };
        if body.param_count != 1
            || body.slots != [ValueType::I32, ValueType::I32, ValueType::Bool]
            || body.outgoing_scalars != if retained { 2 } else { 0 }
        {
            return Err(invalid());
        }
        let mut entries: Vec<_> = (0..bodies.len()).map(|_| None).collect();
        // The old body can use only its general implementation.
        // The successor can have room for just one implementation.
        let (general, current) = if retained {
            (stack_bytes, isize::MAX as usize)
        } else {
            (self.general_stack_bytes, stack_bytes)
        };
        // SAFETY: both implementations use the verified shim. The inflated
        // bounds only make admission more conservative.
        entries[index] = Some(unsafe {
            JitEntry::new(entry, general, 0).with_current(entry, current, 0, false)
        });
        // SAFETY: Entries follow verified body order and the shims live in the test binary.
        Ok(unsafe { JitImage::new(entries, Arc::new(StaticCode)) })
    }
}

unsafe extern "C" fn retained_select(ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
    // SAFETY: Admission supplies a live context and one readable scalar. Read it
    // before either helper can relocate the VM banks.
    let (ctx, mut value) = unsafe { (&mut *ctx, args.read()) };
    loop {
        let mut result = NO_RESULT;
        let exact = [value, MATCH_INPUT as u64];
        // SAFETY: The verified exact call takes two scalars from a disjoint window.
        let status = unsafe { (ctx.call)(ctx.runtime, EXACT_PC, exact.as_ptr(), &mut result) };
        EXACT_CALL.with(|probe| probe.set(Some((status, result))));
        if status != JIT_STATUS_OK {
            return status;
        }
        let pc = if result == 0 {
            BASE_RETURN_PC
        } else {
            let outgoing = [0];
            result = NO_RESULT;
            // SAFETY: The certified self call takes one scalar from this window.
            let status =
                unsafe { (ctx.call)(ctx.runtime, TAIL_PC, outgoing.as_ptr(), &mut result) };
            DIRECT_CALL.with(|probe| probe.set(Some((status, result))));
            if status == JIT_STATUS_TAIL {
                value = 0;
                continue;
            }
            if status != JIT_STATUS_OK {
                return status;
            }
            TAIL_RETURN_PC
        };
        // SAFETY: The selected PC is this body's return and `out` is disjoint and writable.
        return unsafe { return_scalar(ctx, pc, result, out) };
    }
}

unsafe extern "C" fn current_select(ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
    // SAFETY: Admission supplies the live context and the one readable scalar.
    let (ctx, value) = unsafe { (&mut *ctx, args.read()) };
    // SAFETY: This is the verified current return PC and its writable result slot.
    unsafe { return_scalar(ctx, CURRENT_RETURN_PC, u64::from(value == 0), out) }
}

unsafe fn return_scalar(ctx: &mut JitVmCtx, pc: usize, result: u64, out: *mut u64) -> i32 {
    // SAFETY: The caller supplies its own context, verified return PC and writable result.
    unsafe { out.write(result) };
    ctx.return_pc = pc;
    JIT_STATUS_OK
}

/// Check the independent KBC oracle on the actual inputs before
/// linking. The projected call preserves its PC, not the target operand.
fn checked_fixture(retained: bool) -> VerifiedCompactProgram {
    let product = verify(fixture(retained));
    let (index, expected): (_, &[_]) = if retained {
        (CALLER, &OLD_CODE)
    } else {
        (CURRENT_CALLER, &CURRENT_CODE)
    };
    let code = product.instructions(FunctionRef::new(index)).unwrap();
    assert!(
        code.iter()
            .map(|op| (op.opcode, op.operands))
            .eq(expected.iter().copied())
    );
    if retained {
        assert_eq!(
            [
                code[3].start_pc,
                code[5].start_pc,
                code[8].start_pc,
                code[9].start_pc
            ],
            [EXACT_PC, BASE_RETURN_PC, TAIL_PC, TAIL_RETURN_PC]
        );
    } else {
        assert_eq!(code[2].start_pc, CURRENT_RETURN_PC);
    }
    product
}

fn fixture(retained: bool) -> CompactProgram {
    let mut draft = empty_product("runtime-jit-retained-call");
    let int = Ty::builtin(BuiltinType::I32);
    let flag = Ty::builtin(BuiltinType::Bool);
    if !retained {
        // Consume both retired addresses. The slot stays fixed while
        // select moves to a distinct native address and local ordinal.
        for name in ["decoy", "other"] {
            let decoy = add_body(&mut draft, name, Ty::builtin(BuiltinType::Unit));
            emit(
                &mut draft.functions[decoy],
                Opcode::ReturnUnit,
                Operands::None,
            );
        }
    }
    let caller = add_body(&mut draft, "select", flag.clone());
    parameter(&mut draft, caller, &int);
    let body = &mut draft.functions[caller];
    body.scalars.extend([int, flag].map(SlotType::Value));
    body.max_out_scalars = if retained { 2 } else { 0 };
    let code: &[_] = if retained { &OLD_CODE } else { &CURRENT_CODE };
    for &(opcode, operands) in code {
        emit(body, opcode, operands);
    }
    if retained {
        add_exact_helper(&mut draft);
    }
    draft
}

fn add_exact_helper(draft: &mut CompactProgram) {
    let int = Ty::builtin(BuiltinType::I32);
    let flag = Ty::builtin(BuiltinType::Bool);
    let helper = add_body(draft, "equality", flag.clone());
    assert_eq!(helper, EXACT_HELPER);
    parameter(draft, helper, &int);
    parameter(draft, helper, &int);
    let body = &mut draft.functions[helper];
    body.role = BodyRole::Helper;
    // The shim leaves this helper interpreted; its reference bank also
    // contributes to the tight logical admission limit.
    body.refs
        .push(SlotType::Value(Ty::builtin(BuiltinType::String)));
    body.scalars.push(SlotType::Value(flag));
    emit(body, Opcode::EqI32, Operands::Abc { a: 2, b: 0, c: 1 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 2 });
}

#[test]
fn selected_protocol_preserves_stack_admission_and_executes_the_verified_operands() {
    let cancel = CancellationToken::default();
    let exact = BodyIndex::new(EXACT_HELPER as u32);
    let args = &[Argument::Scalar(7), Argument::Scalar(8)];
    let linked = Published::link(verify(fixture(true)), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.with_execution([0, 0], &cancel, |execution| {

        // The unused reference slot in the helper still consumes stack budget.
        let limits = execution.limits;
        let retained = execution.image.code.resolved(BodyIndex::new(CALLER as u32)).child(exact);
        execution.limits.max_stack_bytes = size_of::<CallFrame>() + 3 * size_of::<u64>();
        assert!(matches!(
            execution.reenter_admitted((exact, None), Some(retained.clone()), None, args, ResultOwner::Rust),
            Err(error) if matches!(error.fault, Fault::StackOverflow) && error.location.is_none()
        ));
        execution.limits = limits;
        execution.scratch.reentry_depth = u8::MAX;
        assert!(matches!(
            execution.reenter_admitted((exact, None), Some(retained.clone()), None, args, ResultOwner::Rust),
            Err(error) if matches!(error.fault, Fault::NativeStackOverflow) && error.location.is_none()
        ));
        execution.scratch.reentry_depth = 0;
        assert!(matches!(
            execution.reenter_admitted((exact, None), Some(retained), None, args, ResultOwner::Rust),
            Ok(Value::Scalar(0))
        ));
        assert_eq!(execution.scratch.reentry_depth, 0);
    });

    // Same generated identity and signature, different legal operand.
    let mut draft = fixture(true);
    let body = &mut draft.functions[EXACT_HELPER];
    body.words.clear();
    body.debug.origins.clear();
    emit(body, Opcode::EqI32, Operands::Abc { a: 2, b: 0, c: 0 });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 2 });
    let linked = Published::link(verify(draft), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.with_execution([0, 0], &cancel, |execution| {
        assert!(matches!(
            execution.reenter_admitted(
                (exact, None),
                Some(
                    execution
                        .image
                        .code
                        .resolved(BodyIndex::new(CALLER as u32))
                        .child(exact)
                ),
                None,
                args,
                ResultOwner::Rust
            ),
            Ok(Value::Scalar(1))
        ));
    });
}

#[test]
fn retained_vm_call_keeps_only_the_exact_helper_and_reselects_self() {
    let cancel = CancellationToken::default();
    let staged = Published::link(checked_fixture(true), &cancel).unwrap();
    let body = BodyIndex::new(CALLER as u32);
    let caller = staged.revision.code.resolved(body).capture();
    let helper = Arc::downgrade(caller.body.unit.select(BodyIndex::new(EXACT_HELPER as u32)));
    let root = Arc::downgrade(&staged.revision);
    let shared = SharedProgram::new(staged);
    let current = {
        let base = shared.committed();
        let change = patch::bodies(&base, checked_fixture(false).program().clone());
        patch::prepare(&base, &change, &cancel).unwrap()
    };
    shared.publish(current).unwrap();
    assert!(root.upgrade().is_none());
    assert!(helper.upgrade().is_some());
    let mut vm = Vm::dedicated(shared.snapshot(), RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    vm.with_execution([0, 5], &cancel, |execution| {
        execution
            .enter_body(
                body,
                None,
                Some(caller),
                None,
                &[Argument::Scalar(MATCH_INPUT as u64)],
            )
            .unwrap();
        // Only v1's helper followed by v2's select(0) can return true.
        assert!(matches!(
            execution.run_loop(&mut FaultOrigin::Instruction),
            Ok(Value::Scalar(1))
        ));
    });
    assert_vm_idle(&vm, scoped_base);
    assert!(helper.upgrade().is_none());
}

#[test]
fn retained_native_calls_keep_exact_helper_current_self_and_transactional_admission() {
    let cancel = CancellationToken::default();
    // Three caller locals plus the helper's three slots, overlapping both
    // staged arguments. Admission also needs one ref and two exact leases.
    let tight = 2 * size_of::<CallFrame>()
        + 6 * size_of::<u64>()
        + size_of::<GcSlot>()
        + 2 * size_of::<Selection>();
    let too_large = isize::MAX as usize;
    for (bytes, current_stack_bytes, general_stack_bytes, fault_pc) in [
        (tight, SHIM_STACK_BYTES, too_large, None),
        (tight, too_large, SHIM_STACK_BYTES, None),
        (tight - 1, SHIM_STACK_BYTES, too_large, Some(EXACT_PC)),
        (tight, too_large, too_large, Some(TAIL_PC)),
    ] {
        let old = checked_fixture(true);
        let replacement = checked_fixture(false);
        let expected = |product: &VerifiedCompactProgram, index| {
            let mut body = project(product, FunctionRef::new(index), &cancel).unwrap();
            body.ssa.origin = Some(index as u32);
            body
        };
        let backend = RetainedCallShim {
            // Neither an exact helper nor a self-tail restart requests an
            // exported leaf in the initial eager image. A patch can have
            // callers outside its own batch and keeps the slot export.
            old: expected(&old, CALLER),
            current: JitBody {
                group_result: None,
                export_leaf: Some(LeafExport::Slot(0)),
                ..expected(&replacement, CURRENT_CALLER)
            },
            current_stack_bytes,
            general_stack_bytes,
        };
        let caller = FunctionRef::new(CALLER);
        let [tail] = old.self_tail_calls(caller).unwrap() else {
            panic!("the retained direct call must be a certified self-tail site");
        };
        assert_eq!((tail.call_pc, tail.return_pc), (TAIL_PC, TAIL_RETURN_PC));
        let identity = old.function(caller).unwrap().identity.clone();
        let staged = Published::link_initial(
            old,
            Bindings::default(),
            &JitPreparationConfig::new(JitMode::Eager, Arc::new(backend), false),
            &cancel,
        )
        .unwrap();
        let slot = staged.function_ref(&identity).unwrap();
        let old_body = staged.revision.body_index(slot).unwrap();
        let old_lease = staged.revision.code.resolved(old_body).capture();
        let old_body = old_lease.body.local();
        let retired = Arc::downgrade(&old_lease.body.unit);
        let old_id = staged.revision.image_id();
        let shared = SharedProgram::new(staged);
        let current = {
            let base = shared.committed();
            let change = patch::bodies(&base, replacement.program().clone());
            patch::prepare(&base, &change, &cancel).unwrap()
        };
        assert_eq!(current.next.function_ref(&identity), Some(slot));
        assert_ne!(current.next.revision.body_index(slot).unwrap(), old_body);
        shared.publish(current).unwrap();
        let mut vm = Vm::dedicated(
            shared.snapshot(),
            RuntimeLimits {
                max_stack_bytes: bytes,
                ..RuntimeLimits::default()
            },
        );
        vm.adopt().unwrap();
        let scoped_base = vm.heap.scoped_base();
        vm.with_execution([0, 5], &cancel, |execution| {
            // Named synchronous bodies cannot park. Use real exact admission to
            // model a v1 activation with v2 now the active ordinary dispatch view.
            execution
                .enter_body(
                    old_body,
                    None,
                    Some(old_lease),
                    None,
                    &[Argument::Scalar(MATCH_INPUT as u64)],
                )
                .unwrap();
            let mut origin = FaultOrigin::Instruction;
            let result = execution.run_loop(&mut origin);
            let exact = EXACT_CALL.with(Cell::take);
            let direct = DIRECT_CALL.with(Cell::take);
            let [frame] = execution.scratch.frames.as_slice() else {
                panic!("only the caller may be committed at {fault_pc:?}");
            };
            assert!(!frame.tail_calls_elided());
            assert_eq!(execution.scratch.images.len(), 1);
            assert!(execution.scratch.refs.is_empty());
            assert_eq!(execution.scratch.scalars.len(), 5);
            assert_eq!(execution.scratch.scalars[0], MATCH_INPUT as u64);
            match (fault_pc, result) {
                (None, Ok(Value::Scalar(1))) => {
                    assert_eq!(exact, Some((JIT_STATUS_OK, 1)));
                    assert_eq!(direct, Some((JIT_STATUS_OK, 1)));
                }
                (Some(EXACT_PC), Err(Fault::StackOverflow)) => {
                    assert_eq!(exact, Some((JIT_STATUS_ENGINE_FAULT, NO_RESULT)));
                    assert_eq!(direct, None);
                    assert_eq!(execution.scratch.scalars[2], 0);
                }
                (Some(TAIL_PC), Err(Fault::NativeStackOverflow)) => {
                    assert_eq!(exact, Some((JIT_STATUS_OK, 1)));
                    assert_eq!(direct, Some((JIT_STATUS_ENGINE_FAULT, NO_RESULT)));
                    assert_eq!(
                        execution.scratch.scalars[2], 1,
                        "keep the completed helper result"
                    );
                }
                (expected, Err(fault)) => panic!("unexpected fault at {expected:?}: {fault:?}"),
                (expected, Ok(_)) => panic!("unexpected retained call result at {expected:?}"),
            }
            if let Some(pc) = fault_pc {
                let location = execution.location(origin).unwrap();
                assert_eq!(
                    (location.image_id, location.body, location.pc),
                    (old_id, old_body, pc)
                );
            }
        });
        assert_eq!(vm.jit_entries(), if fault_pc.is_none() { 2 } else { 1 });
        assert_vm_idle(&vm, scoped_base);
        assert!(
            retired.upgrade().is_none(),
            "execution kept the retired lease"
        );
    }
}
