//! Enter native bodies after Compact admission. Helpers borrow execution only
//! for the duration of each synchronous transition.
mod boundary;
mod call;
mod direct;
mod effect;

#[cfg(feature = "jit-dump")]
use crate::{compact::jit::InvocationEntry, heap::GcHeap, jit_metrics};
use std::{
    any::Any,
    ffi::c_void,
    mem,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr::{self, NonNull},
    slice,
    sync::Arc,
};
#[cfg(feature = "jit-dump")]
use std::{
    env,
    io::{self, Write},
};

use kagari_bytecode::word::{
    Opcode,
    read::{Dispatch, PreparedInstruction},
};
#[cfg(test)]
use kagari_exec::jit::ScalarWindow;
use kagari_exec::{
    abi::{
        native_call::{
            EXECUTION_CANCELLATION, JIT_STATUS_ENGINE_FAULT, JIT_STATUS_INVALID_RUNTIME,
            JIT_STATUS_OK,
        },
        representation::SlotBank,
    },
    declarations::native::BufferMethod,
    jit::{
        COUNT_PRIVATE_ENTRIES, JIT_STATUS_TAIL, JitBanks, JitCapacity, JitTrap, JitTrapOrigin,
        JitVmCtx, PollSite,
    },
};
use kagari_types::{
    arithmetic::ArithmeticError,
    scalar::{BuiltinType, error::ScalarError},
    ty::TyKind,
};
#[cfg(all(not(target_family = "wasm"), not(miri)))]
use stacker::remaining_stack as probe_remaining_stack;

use crate::{
    code::{
        BodyIndex, CodeLease, PreparedFunc, ProgramImage,
        compiled::{CompiledCode, NativeEntry, NativeTier},
    },
    compact::jit::{BackendCounts, tier::View},
    heap::GcSlot,
    native::binding::{INVALID_OFFSET, NativeFault, NativeInvoker},
};

use super::{
    CallFrame, Execution, Fault, FaultOrigin, Location, Returned, Vm, aggregate::value::Components,
    call::Reply, text::compare_utf8, valid_scalar,
};

// Leave room for the Rust helper/GC chain even when generated code fills its
// entire measured frame. Each reentry probes the actual remaining thread stack.
const POLL_STACK_MARGIN: usize = 128 * 1024;

#[derive(Default)]
pub(super) struct ActorNative {
    view: Option<View>,
    state: NativeState,
}

#[derive(Default)]
struct NativeState {
    #[cfg(feature = "jit-call-controls")]
    public_entries: bool,
    jit_entries: u64,
    aot_entries: u64,
    // Sorted exact addresses, with no ownership of executable images.
    exclusions: Vec<(u64, u32)>,
}

pub(super) struct NativeActivation<'a> {
    actor: &'a mut NativeState,
    view: Option<&'a View>,
    publication: u64,
}

impl ActorNative {
    /// Freeze the worker view once after static adoption succeeds. A new
    /// root needs its own directory even at the same worker generation.
    pub(super) fn refresh(&mut self, image: &ProgramImage, changed: bool) {
        if changed {
            self.view = None;
        }
        if let Some(tiered) = image.code.compiled().backend() {
            tiered.refresh(&mut self.view);
        }
    }

    /// Conversions and multiple tasks in one scheduler drive all borrow
    /// the same view, including during synchronous reentry.
    pub(super) fn begin(&mut self, image: &ProgramImage) -> NativeActivation<'_> {
        let publication = match image.code.compiled() {
            CompiledCode::Tiered(_) => self.view.as_ref().map_or(0, |view| view.cutoff),
            _ => u64::MAX,
        };
        NativeActivation {
            actor: &mut self.state,
            view: self.view.as_ref(),
            publication,
        }
    }
}

impl Vm {
    pub(crate) fn jit_entries(&self) -> u64 {
        self.native.state.jit_entries
    }

    pub(crate) fn aot_entries(&self) -> u64 {
        self.native.state.aot_entries
    }

    #[cfg(feature = "jit-call-controls")]
    pub(crate) fn set_public_jit_entries(&mut self, enabled: bool) {
        self.native.state.public_entries = enabled;
    }

    pub(crate) fn start_backend_observation(&mut self) {
        self.observation = Some(BackendCounts::default());
    }

    pub(crate) fn take_backend_observation(&mut self) -> Option<BackendCounts> {
        self.observation.take()
    }

    pub(crate) fn set_jit_exclusions(&mut self, locations: &[&Location]) -> Result<(), Fault> {
        let mut exclusions = Vec::new();
        exclusions
            .try_reserve_exact(locations.len())
            .map_err(|_| Fault::AllocationFailure)?;
        exclusions.extend(
            locations
                .iter()
                .map(|site| (site.image_id, site.body.index())),
        );
        exclusions.sort_unstable();
        exclusions.dedup();
        self.native.state.exclusions = exclusions;
        Ok(())
    }
}

impl<'drive> Execution<'drive> {
    #[inline]
    fn native_state(&self) -> Option<&NativeActivation<'drive>> {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return None;
        }
        self.native.as_ref()
    }

    pub(super) fn native_enabled(&self, fresh: bool, entry: Option<&PreparedFunc>) -> bool {
        let Some(state) = self.native_state() else {
            return false;
        };
        let code = self.image.code.compiled();
        if fresh
            && state.actor.exclusions.is_empty()
            && let Some(tiered) = code.backend()
            && tiered.sampling()
            && let Some(&frame) = self.scratch.frames.last()
            && let Some(body) = entry.unwrap_or_else(|| self.body(frame)).machine.get()
        {
            tiered.sample_body(body, state.view, frame.image != 0);
        }
        state.publication != 0 && code.dispatch_enabled()
    }

    #[inline]
    pub(super) fn select_native_entry<'body>(
        &self,
        lease: &'body CodeLease,
        index: BodyIndex,
        prepared: &'body PreparedFunc,
    ) -> Option<(NativeEntry<'body>, bool)>
    where
        'drive: 'body,
    {
        let state = self.native_state()?;
        if state.publication == 0 {
            return None;
        }
        let body = prepared.machine.get()?;
        let view = state.view;
        let adopted = ptr::eq(lease, self.image.code.as_ref());
        let current = view.and_then(|view| view.entry(body, adopted));
        let tier = if view.is_some() {
            NativeTier::Jit
        } else {
            NativeTier::Aot
        };
        let code = current.or_else(|| body.general(view.map_or(0, |view| view.cutoff)))?;
        let entry = NativeEntry {
            tier,
            code,
            // Both reservation and entry must consider the same alternatives.
            current: current.is_some() && (adopted || code.entry().allows_retained_current()),
        };
        if entry.tier == NativeTier::Jit
            && !state.actor.exclusions.is_empty()
            && state
                .actor
                .exclusions
                .binary_search(&(body.group, lease.local_index(index).index()))
                .is_ok()
        {
            return None;
        }
        // The adopted image cannot change during synchronous execution.
        // The same binding is eligible at reservation and actual entry.
        let private = entry.tier == NativeTier::Jit
            && state.actor.exclusions.is_empty()
            && self.scratch.reentry_failure.is_none();
        #[cfg(feature = "jit-call-controls")]
        let private = private && !state.actor.public_entries;
        Some((entry, private))
    }

    #[inline]
    pub(super) fn observe_interpreted(&mut self) {
        #[cfg(feature = "jit-dump")]
        jit_metrics::entered(InvocationEntry::Interpreted);
        if let Some(counts) = self.observation.as_deref_mut() {
            counts.interpreted = counts.interpreted.saturating_add(1);
        }
    }

    // Keep the native invocation and its callback context off
    // the interpreter stack until the driver actually tries native code.
    #[inline(never)]
    pub(super) fn invoke_machine_entry(
        &mut self,
        fault_origin: &mut FaultOrigin,
        prepared: Option<&PreparedFunc>,
    ) -> Result<Option<Reply>, Fault> {
        let frame = *self.scratch.frames.last().expect("admitted frame");
        // The drive already borrows the adopted root and native view.
        // Only retained owners reside in scratch that callbacks can mutate.
        let retained = (frame.image != 0).then(|| Arc::clone(self.frame_lease(frame)));
        let lease = retained.as_ref().unwrap_or(&self.image.code);
        let body = prepared
            .or_else(|| lease.body(frame.body))
            .ok_or(Fault::InvalidEntry)?;
        let Some((
            NativeEntry {
                tier,
                code,
                current,
            },
            private,
        )) = self.select_native_entry(lease, frame.body, body)
        else {
            return Ok(None);
        };
        if body.is_async || frame.pc != body.entry_pc {
            return Ok(None);
        }
        let remaining = remaining_stack();
        // A cold leaf can make the current peak too large. Use the
        // general implementation from the start, before any effects.
        let image = &code.batch.image;
        let entry = code.entry();
        // The frozen view already checked exact body identity and removed
        // any invalidated dependency. A retained frame still owns its original
        // generation and cannot publish pending children under the new root.
        let optimized =
            private && current && check_stack(entry.select(true).stack_bytes(), remaining).is_ok();
        let active = optimized && frame.image == 0;
        let rebound = if private && !current {
            self.native_state()
                .and_then(|state| state.view)
                .and_then(|view| view.rebound(body.machine.get()?))
                .filter(|candidate| {
                    check_stack(candidate.entry().select(true).stack_bytes(), remaining).is_ok()
                })
        } else {
            None
        };
        let native = rebound.as_ref().map_or_else(
            || entry.select(optimized),
            |candidate| candidate.entry().select(true),
        );
        if !optimized && rebound.is_none() {
            check_stack(native.stack_bytes(), remaining)?;
        }
        let headroom = remaining
            .unwrap_or_default()
            .saturating_sub(native.stack_bytes())
            .saturating_sub(2 * POLL_STACK_MARGIN);
        body.lease_literals(self.heap)?;
        self.enter_native_window(frame, body)?;
        let constants = body.constants_ptr();
        let constant_owner = body.constant_owner();
        let state = self.native.as_mut().expect("synchronous native activation");
        let state = &mut *state.actor;
        let total = match tier {
            NativeTier::Jit => &mut state.jit_entries,
            NativeTier::Aot => &mut state.aot_entries,
        };
        *total = total.saturating_add(1);
        #[cfg(feature = "jit-dump")]
        self.scratch
            .frames
            .last_mut()
            .expect("native entry")
            .mark_native(tier);
        if let Some(counts) = self.observation.as_deref_mut() {
            let count = match tier {
                NativeTier::Jit => &mut counts.jit,
                NativeTier::Aot => &mut counts.aot,
            };
            *count = count.saturating_add(1);
        }
        let no_host_handles = self.no_host_handles();
        let mut state = Invocation::new(self.jit_banks(), self);
        let args = state.banks.scalars.cast_const();
        let retained_expansion = rebound.is_some() || (optimized && !active);
        let bindings = if private && !retained_expansion {
            state
                .execution
                .native
                .as_ref()
                .and_then(|activation| activation.view)
                .and_then(View::exports)
                .filter(|code| {
                    headroom >= code.peak
                        && (!code.leaves.is_empty() || (active && !code.closures.is_empty()))
                })
        } else {
            None
        };
        // Freeze the outer frame before lending the Invocation to callbacks.
        // Terminal calls already fit. Pending edges spend machine credit.
        let capacity = if active {
            let largest = image
                .largest_frame()
                .max(bindings.map_or(0, |code| code.peak));
            let machine = headroom
                .checked_div(largest)
                .unwrap_or(0)
                .min(u32::MAX as usize) as u32;
            state.outer = Some((state.execution.scratch.frames.len(), frame.body, machine));
            state.execution.jit_capacity(frame, body, machine)
        } else {
            JitCapacity::INACTIVE
        };
        let mut context = JitVmCtx::new(
            ptr::from_mut(&mut state).cast(),
            native_poll,
            native_call,
            effect::native_effect,
            remember,
        );
        #[cfg(feature = "jit-dump")]
        {
            context.move_bytes = measured_move;
        }
        if EXECUTION_CANCELLATION {
            // The synchronous execution borrows this token across nested calls.
            context.cancel_flag = state.execution.cancel.flag();
        }
        context.capacity = capacity;
        context.constants = constants;
        context.constant_owner = constant_owner;
        if active {
            context.no_host_handles = u8::from(no_host_handles);
            context.struct_epoch = u16::try_from(lease.epoch()).unwrap_or(u16::MAX);
            context.closure_image = lease.image_id();
            context.reserve = Some(reserve);
            context.repeat_ref = Some(repeat_ref);
            context.native_leaf = Some(native_leaf);
        }
        context.finish = Some(direct::finish);
        if let Some(code) = bindings {
            context.bindings = code.leaves.as_ptr();
            state.execution.image.bind_method_rows(&mut context);
            if active {
                // Closure signatures and tags belong to this image. A
                // retained caller may only consume ordinary stable slots.
                let group = body
                    .machine
                    .get()
                    .expect("selected native definition")
                    .group;
                if let Some(closures) = code.closures.get(&group) {
                    context.closures = closures.as_ptr();
                    context.closure_count = closures.count();
                }
            } else {
                context.capacity = JitCapacity::RETAINED;
            }
        }
        if retained_expansion {
            // Retained expansions cannot lend the outer physical frame.
            context.capacity = JitCapacity::available(0, 0, [0, 0]);
        }
        // All payload bits may be valid. An external group entry publishes
        // its marker after the last payload word, leaving zero on failure.
        let mut result = [0; 4];
        #[cfg(feature = "jit-dump")]
        let _metrics = if active && state.execution.scratch.frames.len() == 1 {
            jit_metrics::begin()
        } else {
            None
        };
        // SAFETY: the exact lease owns the code, the admitted scalar prefix
        // and roots are exclusively projected from initialized Scratch.
        // No slice survives entry. The prefix is refreshed after callbacks.
        // The argument pointer is consumed before the first helper.
        // The disjoint answer holds up to three words plus a group marker.
        // The entry never retains pointers or unwinds through the ABI.
        #[cfg(feature = "jit-dump")]
        let first = jit_metrics::entered(match tier {
            NativeTier::Jit => InvocationEntry::Jit,
            NativeTier::Aot => InvocationEntry::Aot,
        });
        let status = unsafe { native.invoke(&mut context, args, result.as_mut_ptr()) };
        #[cfg(feature = "jit-dump")]
        if first && active {
            jit_metrics::completed(frame.body.index(), entry, &context, state.first_call);
        }
        #[cfg(feature = "jit-dump")]
        GcHeap::record_inline(state.banks.inline_hits);
        #[cfg(feature = "jit-dump")]
        if active
            && state.execution.scratch.frames.len() == 1
            && env::var_os("KAGARI_JIT_DUMP").is_some()
        {
            // Count only children of this machine invocation. A call
            // through Runtime starts an independent invocation.
            let _ = writeln!(
                io::stderr(),
                "OUTER_DIRECT_ENTRIES,{}",
                context.direct_entries
            );
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| {
            c.entered += 1;
            c.direct += context.direct_entries;
        });
        let stopped = state.stopped;
        if COUNT_PRIVATE_ENTRIES && context.direct_entries != 0 {
            let total = &mut self
                .native
                .as_mut()
                .expect("native caller")
                .actor
                .jit_entries;
            *total = total.saturating_add(context.direct_entries);
        }
        if let Some(stopped) = stopped {
            return match stopped {
                Stopped::Fault(fault, origin) => {
                    *fault_origin = origin;
                    Err(fault)
                }
                Stopped::Panic(payload) => resume_unwind(payload),
            };
        }
        if let Some((trap, pc)) = JitTrap::from_status(status) {
            return Err(self.native_trap(trap, pc, context.trap_origin, fault_origin));
        }
        if status != JIT_STATUS_OK {
            return Err(Fault::InvalidEntry);
        }
        Ok(Some(self.return_from_jit(
            body,
            context.return_pc,
            result,
        )?))
    }

    /// Only the external entry publishes a completion word. Private calls
    /// deliver a complete result directly under the selected body's ABI.
    pub(super) fn return_from_jit(
        &mut self,
        body: &PreparedFunc,
        pc: usize,
        result: [u64; 4],
    ) -> Result<Reply, Fault> {
        if let Some(shape) = body.native_result()
            && (result[shape.width()] != shape.marker()
                || result[shape.width() + 1..].iter().any(|&word| word != 0))
        {
            return Err(Fault::InvalidEntry);
        }
        self.finish_native_return(body, pc, &result)
    }

    /// Validate the exact site and payload before publishing a group.
    /// Return is not a cancellation or collection boundary.
    fn finish_native_return(
        &mut self,
        body: &PreparedFunc,
        pc: usize,
        result: &[u64],
    ) -> Result<Reply, Fault> {
        let Some((site, instruction)) = body.checked_instruction(pc) else {
            return Err(Fault::InvalidEntry);
        };
        if let Some(shape) = body.native_result() {
            let Some(&frame) = self.scratch.frames.last() else {
                return Err(Fault::InvalidEntry);
            };
            if instruction.dispatch != Dispatch::Word(Opcode::ReturnRef)
                || !ptr::eq(self.body(frame), body)
            {
                return Err(Fault::InvalidEntry);
            }
            let result = Components::read(shape, result, || {
                self.scratch.refs[frame.ref_base as usize + instruction.a() as usize]
            })
            .ok_or(Fault::InvalidEntry)?;
            self.validate_component_root(&result)?;
            self.publish_pc(site);
            return Ok(Reply::Components(result));
        }
        let result = result[0];
        let ty = &body.signature.result;
        let expected = if SlotBank::for_value(ty) == SlotBank::Ref {
            Opcode::ReturnRef
        } else if matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit)) {
            Opcode::ReturnUnit
        } else {
            Opcode::ReturnScalar
        };
        if instruction.dispatch != Dispatch::Word(expected) {
            return Err(Fault::InvalidEntry);
        }
        // The verified instruction start and return bank identify the site.
        // Optional diagnostic mappings do not authorize a machine return.
        let frame = self.scratch.frames.last_mut().ok_or(Fault::InvalidEntry)?;
        frame.pc = site;
        if expected == Opcode::ReturnRef {
            let slot = self.scratch.refs[frame.ref_base as usize + instruction.a() as usize];
            return Ok(Reply::Value(Returned::Ref(slot)));
        }
        if !valid_scalar(ty, result) {
            return Err(Fault::InvalidEntry);
        }
        Ok(Reply::Value(
            if matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit)) {
                Returned::Unit
            } else {
                Returned::Scalar(result)
            },
        ))
    }

    /// The physical caller owns the call PC, even in a retained body.
    /// An unframed child always executes in the adopted image.
    fn trap_instruction(
        &mut self,
        word: usize,
        raw: u64,
        origin: &mut FaultOrigin,
    ) -> Option<PreparedInstruction> {
        let caller = *self.scratch.frames.last()?;
        let parent = self.frame_lease(caller).body(caller.body)?;
        let (pc, instruction) = if let Some(site) = JitTrapOrigin::decode(raw) {
            let (pc, call) = parent.checked_instruction(site.caller_pc as usize)?;
            let valid_call = matches!(call.opcode(), Opcode::CallDirect | Opcode::CallInterface)
                || (caller.image == 0 && call.opcode() == Opcode::CallClosure);
            if !valid_call {
                return None;
            }
            let body = BodyIndex::new(site.body);
            let (_, op) = self.image.code.body(body)?.checked_instruction(word)?;
            *origin = FaultOrigin::PrivateScalar {
                body,
                offset: 0,
                word: word as u32,
            };
            (pc, *op)
        } else {
            let (pc, op) = parent.checked_instruction(word)?;
            (pc, *op)
        };
        self.publish_pc(pc);
        Some(instruction)
    }

    fn native_trap(
        &mut self,
        trap: JitTrap,
        word: usize,
        raw: u64,
        origin: &mut FaultOrigin,
    ) -> Fault {
        let Some(op) = self.trap_instruction(word, raw, origin) else {
            return Fault::InvalidEntry;
        };
        match trap {
            JitTrap::Overflow => Fault::Overflow,
            JitTrap::DivideByZero => {
                Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))
            }
            JitTrap::RemainderByZero => {
                Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::RemainderByZero))
            }
            JitTrap::ShiftOutOfRange => Fault::Numeric(ScalarError::ShiftOutOfRange),
            JitTrap::Trap => Fault::Trap,
            JitTrap::InvalidStringOffset => INVALID_OFFSET.into_fault(),
            JitTrap::InvalidClampBounds => Fault::InvalidClampBounds,
            JitTrap::ArrayIndexOutOfBounds => Fault::ArrayIndexOutOfBounds,
            JitTrap::Cancelled | JitTrap::CancelledBackEdge => {
                if trap == JitTrap::CancelledBackEdge {
                    back_edge(origin, &op, word);
                }
                self.check_cancel().err().unwrap_or(Fault::InvalidEntry)
            }
            JitTrap::NativeFailure => {
                if op.opcode() == Opcode::CallNative
                    && let NativeInvoker::Failure(message) = self
                        .image
                        .native_call(op.extension().function_target())
                        .invoker
                {
                    NativeFault::Failed(message).into()
                } else {
                    Fault::InvalidEntry
                }
            }
        }
    }
}

fn remaining_stack() -> Option<usize> {
    #[cfg(all(not(target_family = "wasm"), not(miri)))]
    return probe_remaining_stack();

    #[cfg(any(target_family = "wasm", miri))]
    None
}

fn check_stack(frame: usize, remaining: Option<usize>) -> Result<(), Fault> {
    let required = frame
        .checked_add(POLL_STACK_MARGIN)
        .ok_or(Fault::NativeStackOverflow)?;
    if remaining.is_some_and(|bytes| bytes >= required) {
        Ok(())
    } else {
        Err(Fault::NativeStackOverflow)
    }
}

/// Reserve headroom for another synchronous drive as well as the generated
/// callee and its helpers. No Rust frame is charged to the VM bank limit.
pub(super) fn check_native_call_stack(frame: usize) -> Result<(), Fault> {
    let frame = frame
        .checked_add(POLL_STACK_MARGIN)
        .ok_or(Fault::NativeStackOverflow)?;
    check_stack(frame, remaining_stack())
}

impl Execution<'_> {
    // Scratch has already charged the physical allocations. One spare frame
    // holds a pending PC and later its publication. Machine credit belongs
    // to the invocation and cannot grow when Scratch moves.
    fn jit_capacity(&self, frame: CallFrame, body: &PreparedFunc, machine: u32) -> JitCapacity {
        let scratch = &self.scratch;
        let spare = scratch.frames.capacity() - scratch.frames.len();
        let cap = |n: usize| n.min(u32::MAX as usize);
        let refs = cap(scratch.refs.capacity()) - (frame.ref_base as usize + body.local_refs);
        let slots =
            cap(scratch.scalars.capacity()) - (frame.scalar_base as usize + body.native_locals());
        JitCapacity::available(cap(spare) as u32, machine, [refs as u32, slots as u32])
    }

    fn jit_banks(&mut self) -> JitBanks {
        let mut banks = JitBanks::default();
        self.refresh_jit_banks(&mut banks);
        banks
    }

    fn refresh_jit_banks(&mut self, banks: &mut JitBanks) {
        debug_assert_eq!(banks.pending, 0);
        banks.literal_base = ptr::null();
        banks.static_roots = self.heap.static_root_bank().cast();
        self.heap.project_callables(banks);
        let frame = *self.scratch.frames.last().expect("admitted native frame");
        let outgoing = frame.scalar_base as usize + self.body(frame).native_locals();
        let scratch = &mut *self.scratch;
        // Keep one PC per spare frame at the high end of the allocation.
        // Only Runtime needs to know the size or layout of CallFrame.
        let spare = scratch.frames.capacity() - scratch.frames.len();
        banks.sites = scratch
            .frames
            .as_mut_ptr()
            .wrapping_add(scratch.frames.capacity())
            .cast::<u32>()
            .wrapping_sub(spare);
        banks.roots = scratch
            .refs
            .as_mut_ptr()
            .wrapping_add(frame.ref_base as usize)
            .cast();
        // A pending child starts at or above this outgoing base. Its
        // admitted extent bounds the raw stage, including spare storage.
        // Only the child's current scalar inputs are live there.
        banks.staged = scratch.scalars.as_mut_ptr().wrapping_add(outgoing);
        banks.scalars = scratch
            .scalars
            .as_mut_ptr()
            .wrapping_add(frame.scalar_base as usize);
        banks.ceiling = self.heap.reservation_ceiling();
        banks.heap = ptr::from_mut(self.heap).cast();
    }
}

/// Generated code sees only the JitBanks prefix. Reentry has its own
/// invocation and may move any backing vector.
#[repr(C)]
struct Invocation<'run, 'vm> {
    banks: JitBanks,
    execution: &'run mut Execution<'vm>,
    // Frozen at active entry only. A rebound entry can also have zero credit.
    outer: Option<(usize, BodyIndex, u32)>,
    stopped: Option<Stopped>,
    #[cfg(feature = "jit-dump")]
    first_call: Option<usize>,
}

enum Stopped {
    Fault(Fault, FaultOrigin),
    Panic(Box<dyn Any + Send>),
}

impl<'run, 'vm> Invocation<'run, 'vm> {
    fn new(banks: JitBanks, execution: &'run mut Execution<'vm>) -> Self {
        Self {
            banks,
            execution,
            outer: None,
            stopped: None,
            #[cfg(feature = "jit-dump")]
            first_call: None,
        }
    }

    fn helper(
        &mut self,
        run: impl FnOnce(&mut Execution<'_>, &mut FaultOrigin) -> Result<i32, Fault>,
    ) -> i32 {
        if self.stopped.is_some() {
            return JIT_STATUS_ENGINE_FAULT;
        }
        let mut origin = FaultOrigin::Instruction;
        self.stopped = Some(
            match catch_unwind(AssertUnwindSafe(|| {
                // An already published frame received its inputs in place.
                // Neither kind of transition lends them to a later child.
                let inputs = mem::take(&mut self.banks.inputs);
                if self.banks.pending != 0 {
                    let count = mem::take(&mut self.banks.pending);
                    #[cfg(feature = "jit-dump")]
                    jit_metrics::record(|c| {
                        c.chains += 1;
                        c.published += count;
                    });
                    // SAFETY: the executing chain initialized the pending
                    // PCs, root locals, youngest outgoing roots and
                    // live scalar operands. Publication clears any gaps.
                    unsafe {
                        direct::publish(
                            self.banks.sites,
                            count,
                            self.banks.staged,
                            inputs,
                            self.execution,
                        )?;
                    }
                }
                let status = run(self.execution, &mut origin)?;
                // Successful self-tail restarts also reborrow the scalar
                // window, even if its address did not change.
                self.execution.refresh_jit_banks(&mut self.banks);
                Ok(status)
            })) {
                Ok(Ok(status)) => return status,
                Ok(Err(fault)) => Stopped::Fault(fault, origin),
                Err(payload) => Stopped::Panic(payload),
            },
        );
        JIT_STATUS_ENGINE_FAULT
    }
}

/// The emitter has already committed the store, including its card byte.
/// This leaf can run below unpublished frames. It touches neither bank.
unsafe extern "C" fn remember(runtime: *mut c_void, parent: *mut u8) {
    // SAFETY: the synchronous invocation lends the heap exclusively. The
    // owner is an old object with REMEMBERED clear. No fallible callback,
    // collection, or script reentry occurs during the append.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    unsafe { state.execution.heap.remember_generated(parent) };
    state.execution.heap.renew_leaf(&mut state.banks);
}

/// A miss leaves all initialized banks untouched. No callback, growth
/// or collection can observe a pending chain or an uninitialized object.
unsafe extern "C" fn reserve(runtime: *mut c_void, request: usize) -> *mut u8 {
    // SAFETY: the running invocation lends its allocator exclusively.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    // SAFETY: admission pins this image. Generated code proves storage
    // by type or excludes Host handles, including for captures. It
    // completes initialization before any transfer or safepoint.
    let slot = leaf(state, |e| unsafe {
        e.heap
            .reserve_native(request, e.image.image_id(), |address| {
                e.image.code.native_target(address)
            })
    });
    state.execution.heap.project_callables(&mut state.banks);
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| {
        c.reserves += 1;
        c.misses += usize::from(slot.is_null());
    });
    slot
}

/// Like reserve, but the count chooses the class at execution time. The
/// verified reference operand stays live even in an unpublished child.
unsafe extern "C" fn repeat_ref(runtime: *mut c_void, value: *mut c_void, count: u64) -> *mut u8 {
    // SAFETY: the active invocation owns the heap. The machine caller has
    // excluded Host handles and supplied one transparent root-bank word.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let element = unsafe { ptr::from_ref(&value).cast::<GcSlot>().read() };
    leaf(state, |e| unsafe { e.heap.try_repeat_ref(element, count) })
}

/// A sealed same-image operation. Read the current window, which can
/// be above the last published frame. No operation can collect.
unsafe extern "C" fn native_leaf(
    runtime: *mut c_void,
    slot: u32,
    roots: *const *mut c_void,
    args: *const u64,
    pending: usize,
) -> *mut u8 {
    // SAFETY: as for reserve. The pinned image owns this installed slot.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| c.leaves += 1);
    leaf(state, |e| {
        let linked = e.image.native_call(slot);
        // Only installed slot moves borrow both argument windows. A
        // CopyFrom takes no scalar arguments. Capture the success word
        // before committing, including in a pending child.
        let windows = || {
            let [refs, scalars] = linked.argument_counts;
            // SAFETY: the linked move roots its receiver and any other
            // array until the operation completes without collecting.
            unsafe {
                let committed = NonNull::new(roots.read())?;
                let refs = slice::from_raw_parts(roots.cast(), refs);
                let scalars = if scalars == 0 {
                    &[]
                } else {
                    slice::from_raw_parts(args, scalars)
                };
                Some((committed, refs, scalars))
            }
        };
        match &linked.invoker {
            NativeInvoker::Buffer(buffer) if buffer.operation == BufferMethod::New => {
                // SAFETY: the constructor takes a single staged u64.
                e.heap
                    .try_new_buffer(buffer.storage.physical(), unsafe { args.read() })
            }
            NativeInvoker::StringCompare => {
                let layout = linked.result.ordering_leaf()?;
                let roots = roots.cast::<GcSlot>();
                // SAFETY: the sealed adapter takes exactly two rooted Strings.
                // Both the bare and optional results are immediate.
                let order = unsafe {
                    let left = e.heap.string(roots.read()).ok()?;
                    let right = e.heap.string(roots.add(1).read()).ok()?;
                    // A second batch requires Runtime's ordinary call boundary.
                    compare_utf8(left, right, || Err(())).ok()?
                };
                let (tag, bits) = layout.immediate(order);
                GcSlot::inline_leaf(tag, bits)
            }
            NativeInvoker::Guard(operation) => {
                // SAFETY: this installed Unit operation takes one rooted
                // Guard. Read it before committing an acquisition or release.
                let (owner, committed) =
                    unsafe { (roots.cast::<GcSlot>().read(), NonNull::new(roots.read())?) };
                e.try_guard_leaf(owner, *operation, pending)?;
                Some(committed.as_ptr().cast())
            }
            NativeInvoker::Buffer(buffer) => {
                let (committed, refs, scalars) = windows()?;
                // SAFETY: the installed move has no access outside these windows.
                unsafe { buffer.move_slots(e.heap, refs, scalars) }.ok()?;
                Some(committed.as_ptr().cast())
            }
            NativeInvoker::Array(array) => {
                let (committed, refs, scalars) = windows()?;
                // SAFETY: both complete tails have the installed element type.
                unsafe { array.move_slots(e.heap, refs, scalars) }.ok()?;
                Some(committed.as_ptr().cast())
            }
            NativeInvoker::StringSlice(_) => {
                // SAFETY: the checked receiver and both offsets remain in
                // their original slots. The shared heap loan excludes GC.
                let (source, start, end) = unsafe {
                    let input = roots.cast::<GcSlot>().read();
                    (e.heap.string(input).ok()?, args.read(), args.add(1).read())
                };
                let text = source.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)?;
                let literal = e.shared_literal(text)?;
                // Retain provenance over the entire immutable object.
                Some(ptr::from_ref(literal).cast_mut().cast())
            }
            _ => None,
        }
    })
}

#[cfg(feature = "jit-dump")]
unsafe extern "C" fn measured_move(
    dst: *mut c_void,
    src: *const c_void,
    len: usize,
) -> *mut c_void {
    jit_metrics::record(|c| c.copied_bytes += len);
    // SAFETY: generated code proved both byte extents before entry.
    unsafe { ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), len) };
    dst
}

fn leaf(
    state: &mut Invocation<'_, '_>,
    run: impl FnOnce(&mut Execution<'_>) -> Option<*mut u8>,
) -> *mut u8 {
    let result = catch_unwind(AssertUnwindSafe(|| run(state.execution)));
    state.execution.heap.renew_leaf(&mut state.banks);
    match result {
        Ok(slot) => slot.unwrap_or(ptr::null_mut()),
        Err(panic) => {
            state.stopped = Some(Stopped::Panic(panic));
            ptr::null_mut()
        }
    }
}

fn back_edge(origin: &mut FaultOrigin, op: &PreparedInstruction, pc: usize) {
    if let FaultOrigin::PrivateScalar { offset, .. } = origin {
        *offset = (op.next_pc(pc) - pc - 1) as u32;
    } else {
        *origin = FaultOrigin::ForLoopBackEdge;
    }
}

unsafe extern "C" fn native_poll(runtime: *mut c_void, raw_site: usize) -> i32 {
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| c.polls += 1);
    let Some((site, inlined)) = PollSite::inlined(raw_site) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    // SAFETY: the trusted entry passes its own invocation pointer and calls
    // one helper at a time. Nested entries have their own invocation state.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    if state.stopped.is_some() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    // The token check cannot collect, reenter or change any frame. Only
    // cancellation needs a published stack and a diagnostic word PC.
    let Err(fault) = state.execution.check_cancel() else {
        return JIT_STATUS_OK;
    };
    if raw_site & PollSite::UNFRAMED != 0 {
        // No materialization here. The nearest framed ancestor has to
        // publish its roots and pending chain before resolving the word.
        return match site {
            PollSite::Instruction(pc) => JitTrap::Cancelled.status(pc),
            PollSite::ForLoopBackEdge(pc) => JitTrap::CancelledBackEdge.status(pc),
        }
        .unwrap_or(JIT_STATUS_INVALID_RUNTIME);
    }
    state.helper(|execution, origin| {
        let (pc, poll_origin) = match site {
            PollSite::Instruction(pc) => (pc, FaultOrigin::Instruction),
            PollSite::ForLoopBackEdge(pc) => (pc, FaultOrigin::ForLoopBackEdge),
        };
        if let Some(at) = inlined {
            let raw = JitTrapOrigin::encode(at.body as usize, at.caller_pc as usize)
                .ok_or(Fault::InvalidEntry)?;
            let op = execution
                .trap_instruction(pc, raw, origin)
                .ok_or(Fault::InvalidEntry)?;
            if matches!(site, PollSite::ForLoopBackEdge(_)) {
                back_edge(origin, &op, pc);
            }
        } else {
            execution.advance(pc);
            *origin = poll_origin;
        }
        Err(fault)
    })
}

unsafe extern "C" fn native_call(
    runtime: *mut c_void,
    pc: usize,
    args: *const u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: as for `native_poll`. The caller retains its own native stack
    // window and out pointer without exposing either to a nested call.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    // Reentry on this thread has a different Invocation. A published
    // or pending private child shares this one but has separate credit.
    #[cfg(feature = "jit-dump")]
    if state.banks.pending == 0 && state.execution.scratch.frames.len() == 1 {
        state.first_call.get_or_insert(pc);
    }
    let outer = state.outer;
    let mut renewed = JitCapacity::INACTIVE;
    let status = state.helper(|execution, origin| {
        // SAFETY: this PC identifies the verified caller's live scalar window.
        let reply = unsafe { execution.call_from_jit(pc, args, origin) }?;
        // A published child shares this Invocation and has zero pending
        // depth, but cannot pop the outer frame. Banked calls never restart.
        if args.is_null()
            && let Some((depth, body, machine)) = outer
            && execution.scratch.frames.len() == depth
            && execution.scratch.reentry_failure.is_none()
            && let Some(&frame) = execution.scratch.frames.last()
            && frame.image == 0
            && frame.body == body
        {
            renewed = execution.jit_capacity(frame, execution.body(frame), machine);
        }
        match reply {
            None => Ok(JIT_STATUS_TAIL),
            Some(Reply::Value(Returned::Unit | Returned::Ref(_))) => Ok(JIT_STATUS_OK),
            Some(Reply::Value(Returned::Scalar(bits))) => {
                // SAFETY: successful scalar calls publish to this disjoint slot.
                unsafe { out.write(bits) };
                Ok(JIT_STATUS_OK)
            }
            Some(Reply::Components(words)) => {
                // SAFETY: the selected call site, including a grouped Buffer
                // read, owns a disjoint result area of the selected width.
                unsafe {
                    out.copy_from_nonoverlapping(
                        words.words.as_slice().as_ptr(),
                        words.words.width(),
                    )
                };
                Ok(JIT_STATUS_OK)
            }
        }
    });
    state.banks.renewed_capacity = renewed;
    status
}

#[cfg(test)]
pub(super) fn invoke_poll_for_test(execution: &mut Execution<'_>, site: PollSite) -> i32 {
    let mut state = Invocation::new(execution.jit_banks(), execution);
    // SAFETY: the test supplies a verified PC in its live admitted frame.
    unsafe {
        native_poll(
            ptr::from_mut(&mut state).cast(),
            site.encode().expect("verified test poll"),
        )
    }
}

/// # Safety
/// The active test frame, word PC, and both banks must satisfy the verified JIT
/// effect contract, including the live reference bank and scalar carriers.
/// A pending chain requires initialized root windows and current scalar inputs.
#[cfg(test)]
pub(super) unsafe fn invoke_effect_for_test(
    execution: &mut Execution<'_>,
    pc: usize,
    pending: Option<(&[u32], usize)>,
    input: (u16, u64),
) -> i32 {
    let mut banks = execution.jit_banks();
    let scalars = if let Some((sites, refs)) = pending {
        let frames = &execution.scratch.frames;
        assert!(sites.len() <= frames.capacity() - frames.len());
        // SAFETY: each spare frame holds one PC and the input slice is
        // disjoint from frame storage. Inputs name the deepest child.
        unsafe {
            banks
                .sites
                .copy_from_nonoverlapping(sites.as_ptr(), sites.len())
        };
        banks.pending = sites.len();
        banks.roots = banks.roots.wrapping_add(refs);
        banks.staged
    } else {
        banks.scalars
    };
    let (slot, value) = input;
    banks.inputs[0] = ScalarWindow {
        base: slot,
        count: 1,
    };
    // SAFETY: the test admits the scalar input in the active frame.
    unsafe { scalars.add(usize::from(slot)).write(value) };
    let mut state = Invocation::new(banks, execution);
    // SAFETY: test inputs and any pending windows stay live until publication.
    let status = unsafe { effect::native_effect(ptr::from_mut(&mut state).cast(), pc) };
    assert_eq!(state.banks.inputs, [ScalarWindow::default(); 2]);
    status
}

#[cfg(test)]
mod tests {
    use super::{Fault, Invocation, POLL_STACK_MARGIN, check_stack, leaf};
    use crate::{
        code::tests::{calling_product, i32_constant, projection::link_projected, verify},
        heap::arrays::ArrayInit,
        vm::{RuntimeLimits, Vm},
    };
    use kagari_base::cancellation::CancellationToken;
    use std::ptr;

    #[test]
    fn committed_leaf_move_revokes_inline_reservation_on_log_failure() {
        let cancel = CancellationToken::default();
        let linked =
            link_projected(verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
        let entry = linked.image.entry().unwrap();
        let mut vm = Vm::dedicated(linked.image, RuntimeLimits::default());
        vm.with_execution([0, 1], &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            let heap = &mut *execution.heap;
            let child = heap.alloc_leaf(0, &[42]).unwrap();
            let displaced = heap.alloc_leaf(0, &[17]).unwrap();
            // SAFETY: the entry has no managed inputs. The explicit root
            // is the only live managed value until the noncollecting move.
            unsafe {
                let parent = heap
                    .init_array(ArrayInit::Refs(&[child, displaced]), |heap, bytes| {
                        heap.check_allocation(bytes)
                    })
                    .unwrap();
                heap.collect(&[parent]).unwrap();
                heap.fail_next_dirty_append();
                let mut state = Invocation::new(execution.jit_banks(), execution);
                assert!(state.banks.ceiling > 0);
                let mut committed = 0u8;
                let result = leaf(&mut state, |e| {
                    e.heap.array_copy(parent, 0, parent, 1, 1).ok()?;
                    Some(ptr::from_mut(&mut committed))
                });
                assert_eq!(result, ptr::from_mut(&mut committed));
                assert_eq!(state.banks.ceiling, 0);
                assert!(state.execution.heap.try_repeat_ref(child, 2).is_none());
                state.execution.heap.collect(&[parent]).unwrap();
                assert_eq!(state.execution.heap.array_ref(parent, 1), Ok(child));
                assert!(state.execution.jit_banks().ceiling > 0);
            }
        });
    }

    #[test]
    fn machine_stack_admission_requires_a_known_complete_bound() {
        assert!(matches!(
            check_stack(0, None),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(matches!(
            check_stack(1, Some(POLL_STACK_MARGIN)),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(check_stack(1, Some(POLL_STACK_MARGIN + 1)).is_ok());
    }
}
