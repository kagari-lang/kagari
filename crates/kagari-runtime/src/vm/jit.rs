//! Enter native bodies after Compact admission. Helpers borrow execution only
//! for the duration of each synchronous transition.
pub(super) mod boundary;
mod call;
mod direct;
mod effect;
#[cfg(all(not(miri), any(target_arch = "x86_64", target_arch = "aarch64")))]
mod exit;
#[cfg(feature = "gc-stress")]
mod preflight;
#[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
mod projection;
#[cfg(test)]
mod recorder;
mod text;

#[cfg(feature = "jit-dump")]
use crate::{compact::jit::InvocationEntry, jit_metrics};
use std::{
    any::Any,
    ffi::c_void,
    mem,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr, slice,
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
    heap::ArrayKind,
    jit::{
        COUNT_PRIVATE_ENTRIES, JIT_STATUS_TAIL, JitBanks, JitCapacity, JitTrap, JitTrapOrigin,
        JitVmCtx, PollSite, origins::Transition,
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
        BodyId, BodyIndex, PreparedFunc, Selection,
        compiled::{CompiledCode, NativeEntry, NativeTier},
    },
    compact::jit::{BackendCounts, tier::NativeView},
    heap::{GcHeap, GcSlot, storage::SHORT_TEXT},
    native::binding::{INVALID_OFFSET, NativeFault, NativeInvoker},
};

use super::{
    Execution, ExecutionView, Fault, FaultOrigin, Location, Returned, TAIL_ELIDED_BIT, Vm,
    aggregate::value::Components,
    call::Reply,
    check_execution_cancel,
    native::guard::{GuardFloor, GuardOwner},
    segments::NativeSegment,
    valid_scalar,
};

// Leave room for the Rust helper/GC chain even when generated code fills its
// entire measured frame. Each reentry probes the actual remaining thread stack.
const POLL_STACK_MARGIN: usize = 128 * 1024;

#[derive(Default)]
pub(super) struct ActorNative {
    #[cfg(feature = "jit-call-controls")]
    public_entries: bool,
    jit_entries: u64,
    aot_entries: u64,
    // Sorted exact addresses, with no ownership of executable images.
    exclusions: Vec<BodyId>,
}

pub(super) struct NativeActivation<'a> {
    actor: &'a mut ActorNative,
    view: Option<&'a NativeView>,
    publication: u64,
}

impl ActorNative {
    /// Conversions and multiple tasks in one scheduler drive all borrow
    /// the same view, including during synchronous reentry.
    pub(super) fn begin<'a>(&'a mut self, view: &'a ExecutionView) -> Option<NativeActivation<'a>> {
        let publication = match &view.revision.compiled {
            CompiledCode::Bytecode => return None,
            CompiledCode::Jit(cache) if !cache.eager() => {
                view.native.as_ref().map_or(0, NativeView::cutoff)
            }
            _ => u64::MAX,
        };
        Some(NativeActivation {
            actor: self,
            view: view.native.as_ref(),
            publication,
        })
    }
}

impl Vm {
    pub(crate) fn jit_entries(&self) -> u64 {
        self.native.jit_entries
    }

    pub(crate) fn aot_entries(&self) -> u64 {
        self.native.aot_entries
    }

    #[cfg(feature = "jit-call-controls")]
    pub(crate) fn set_public_jit_entries(&mut self, enabled: bool) {
        self.native.public_entries = enabled;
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
        exclusions.extend(locations.iter().map(|site| BodyId {
            image: site.image_id,
            local: site.body.index(),
        }));
        exclusions.sort_unstable();
        exclusions.dedup();
        self.native.exclusions = exclusions;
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
        let code = &self.image.compiled;
        if fresh
            && state.actor.exclusions.is_empty()
            && let Some(tiered) = code.backend()
            && tiered.sampling()
            && let Some(&frame) = self.scratch.frames.last()
            && let Some(address) = entry.unwrap_or_else(|| self.body(frame)).native_index()
            && let Some(body) = state.view.and_then(|view| {
                view.lookup(
                    address.index(),
                    (frame.image != 0).then(|| self.resolved(frame).body.id()),
                )
            })
        {
            tiered.sample_body(body, state.view, frame.image != 0);
        }
        state.publication != 0 && code.dispatch_enabled()
    }

    #[inline]
    pub(super) fn select_native_entry<'body>(
        &self,
        retained: Option<&Selection>,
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
        let Some(view) = state.view else {
            return Some((
                NativeEntry {
                    tier: NativeTier::Aot,
                    code: prepared.aot.get()?,
                    current: false,
                    rebound: None,
                },
                false,
            ));
        };
        let id = retained.map_or_else(
            || self.image.code.resolved(index).body.id(),
            |s| s.body.id(),
        );
        let (code, current, rebound) = view.machine(id)?;
        let adopted = retained.is_none();
        let current = current && (adopted || code.entry().allows_retained_current());
        if !state.actor.exclusions.is_empty() && state.actor.exclusions.binary_search(&id).is_ok() {
            return None;
        }
        // The adopted image cannot change during synchronous execution.
        // The same binding is eligible at reservation and actual entry.
        let private = state.actor.exclusions.is_empty() && self.scratch.reentry_failure.is_none();
        #[cfg(feature = "jit-call-controls")]
        let private = private && !state.actor.public_entries;
        let rebound = if private && !current { rebound } else { None };
        Some((
            NativeEntry {
                tier: NativeTier::Jit,
                code,
                current,
                rebound,
            },
            private,
        ))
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
        let retained = (frame.image != 0).then(|| self.resolved(frame).capture());
        let lease = retained
            .as_ref()
            .map_or_else(|| self.image.code.resolved(frame.body), Selection::resolved);
        let body = prepared.unwrap_or_else(|| lease.function());
        let Some((
            NativeEntry {
                tier,
                code,
                current,
                rebound,
            },
            private,
        )) = self.select_native_entry(retained.as_ref(), frame.body, body)
        else {
            return Ok(None);
        };
        if body.is_async || frame.pc != body.entry_pc {
            return Ok(None);
        }
        // Anchor the floor in the fixed caller itself, not in a helper whose
        // frame could be deeper than stacker's. If stacker samples D bytes
        // below us, subtracting its remaining count raises the floor by D.
        #[cfg(all(not(miri), any(target_arch = "x86_64", target_arch = "aarch64")))]
        let sp = {
            let sp: usize;
            // SAFETY: read the current SP without touching memory or flags.
            unsafe {
                #[cfg(target_arch = "x86_64")]
                core::arch::asm!("mov {}, rsp", out(reg) sp, options(nostack, preserves_flags));
                #[cfg(target_arch = "aarch64")]
                core::arch::asm!("mov {}, sp", out(reg) sp, options(nostack, preserves_flags));
            }
            Some(sp)
        };
        #[cfg(any(miri, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
        let sp: Option<usize> = None;
        let remaining = remaining_stack();
        // A cold leaf can make the current peak too large. Use the
        // general implementation from the start, before any effects.
        let entry = code.entry();
        // The frozen view already checked exact body identity and removed
        // any invalidated dependency. A retained frame still owns its original
        // generation; private overrides require an explicit binding.
        let optimized =
            private && current && check_stack(entry.select(true).stack_bytes(), remaining).is_ok();
        let active = optimized && frame.image == 0;
        let rebound = rebound.filter(|candidate| {
            check_stack(candidate.entry().select(true).stack_bytes(), remaining).is_ok()
        });
        let selected = rebound.unwrap_or(code);
        let image = &selected.batch.image;
        let native = selected.entry().select(optimized || rebound.is_some());
        let usable = check_stack(native.stack_bytes(), remaining)?;
        // Keep the additional synchronous-drive reserve for private nesting.
        // A public entry can fit even when no private child may start.
        let private_bytes = usable.saturating_sub(POLL_STACK_MARGIN);
        let headroom = private_bytes.saturating_sub(native.stack_bytes());
        let checked = image.checks_stack();
        let stack_limit = if checked {
            sp.and_then(|sp| sp.checked_sub(private_bytes))
                .ok_or(Fault::NativeStackOverflow)?
        } else {
            usize::MAX
        };
        let bounds = if tier == NativeTier::Jit && !image.functions().is_empty() {
            let high = sp.ok_or(Fault::NativeStackOverflow)?;
            let low = high.checked_sub(usable).ok_or(Fault::NativeStackOverflow)?;
            Some((low, high))
        } else {
            None
        };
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
        let guard_floor = self.scratch.guard_mark();
        let previous = mem::replace(&mut self.scratch.guard_floor, guard_floor);
        let scope = GuardFloorReset {
            execution: self,
            previous,
        };
        let mut state = Invocation::new(JitBanks::default(), scope.execution);
        let retained_expansion = rebound.is_some() || (optimized && !active);
        let bindings = if private && !retained_expansion {
            state
                .execution
                .native
                .as_ref()
                .and_then(|activation| activation.view)
                .and_then(NativeView::exports)
                .filter(|code| {
                    code.peak != 0
                        && (checked || headroom >= code.peak)
                        && (!code.leaves.is_empty() || (active && !code.closures.is_empty()))
                })
        } else {
            None
        };
        let capacity = if active || retained_expansion {
            JitCapacity::CURRENT
        } else {
            JitCapacity::INACTIVE
        };
        let mut context = JitVmCtx::new(
            ptr::null_mut(),
            native_poll,
            native_call,
            effect::native_effect,
            remember,
        );
        #[cfg(feature = "jit-dump")]
        {
            context.compare_bytes = jit_metrics::compare_bytes;
            context.move_bytes = measured_move;
        }
        if EXECUTION_CANCELLATION {
            // The synchronous execution borrows this token across nested calls.
            context.cancel_flag = state.execution.cancel.flag();
        }
        context.capacity = capacity;
        context.stack_limit = stack_limit;
        context.constants = constants;
        context.constant_owner = constant_owner;
        if active {
            context.no_host_handles = u8::from(no_host_handles);
            context.struct_epoch = u16::try_from(lease.descriptors.epoch()).unwrap_or(u16::MAX);
            context.closure_image = lease.descriptors.image_id();
            context.reserve = Some(reserve);
            context.repeat_ref = Some(repeat_ref);
            context.repeat_scalar = Some(repeat_scalar);
            context.repeat_slots = GcHeap::repeat_slots();
            context.new_buffer = Some(new_buffer);
            context.unit_leaf = Some(unit_leaf);
            context.short_text = SHORT_TEXT.as_ptr().cast();
            context.copy_slice = Some(text::copy_slice);
        }

        if let Some(code) = bindings {
            context.binding_stack_bound = code.peak;
            context.bindings = code.leaves.as_ptr();
            state.execution.image.bind_method_rows(&mut context);
            if active {
                // Closure signatures and tags belong to this image. A
                // retained caller may only consume ordinary stable slots.
                let group = lease.body.id().image;
                if let Some(closures) = code.closures.get(&group) {
                    context.closures = closures.as_ptr();
                    context.closure_count = closures.count();
                }
            } else {
                context.capacity = JitCapacity::RETAINED;
            }
        }
        let mut segment =
            bounds.map(|(low, high)| NativeSegment::new(state.execution.scratch, image, low, high));
        if segment.is_some() {
            #[cfg(all(not(miri), any(target_arch = "x86_64", target_arch = "aarch64")))]
            {
                context.call = exit::call;
                context.effect = exit::effect;
                #[cfg(feature = "gc-stress")]
                if active && state.execution.heap.stress.is_some() {
                    context.stress_probe = Some(preflight::probe);
                    context.stress_stop = Some(exit::stress_stop);
                }
            }
            context.guard_len = state.execution.scratch.guards.len();
            context.release_guards = Some(release_guards);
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
        // SAFETY: the drive pins the JIT snapshot or the AOT mount. The admitted scalar prefix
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
        let ctx = ptr::from_mut(&mut context);
        if let Some(link) = &mut segment {
            state.context = ctx;
            // SAFETY: the stack-local segment and frozen view remain pinned
            // until the matching pop. No Rust unwind crosses this ABI.
            unsafe { link.push(state.execution.scratch) };
        }
        // Publish the exclusive callback loan after the last setup borrow.
        state.execution.refresh_jit_banks(&mut state.banks);
        let args = state.banks.scalars.cast_const();
        unsafe { (*ctx).runtime = ptr::from_mut(&mut state).cast() };
        let status = unsafe { native.invoke(ctx, args, result.as_mut_ptr()) };
        if let Some(link) = &mut segment {
            // SAFETY: synchronous nested entries have already popped.
            unsafe { link.pop(state.execution.scratch) };
        }
        // No callback may unwind through the machine entry. Restore logical
        // ownership here even when a fault or panic has disabled helpers.
        state.execution.release_guards_to(guard_floor);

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
            c.projections = [
                state.banks.reserve_projection,
                state.banks.closure_projection,
                state.banks.claim_projection,
                state.banks.publication_projection,
            ];
        });
        #[cfg(feature = "gc-stress")]
        if let Some(stress) = &mut state.execution.heap.stress {
            let [ready, traced] = state.banks.stress_hits;
            stress.counters().hits += (ready + traced) as u64;
            stress.counters().post_trace_hits += traced as u64;
            stress.counters().uncovered += state.banks.stress_uncovered as u64;
        }
        let stopped = state.stopped;
        drop(scope);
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
            let fault = self.native_trap(trap, pc, context.trap_origin, fault_origin);
            if context.trap_tail_elided != 0 {
                if let FaultOrigin::PrivateScalar { tail, .. } = fault_origin {
                    *tail = true;
                } else {
                    self.scratch
                        .frames
                        .last_mut()
                        .expect("native caller")
                        .destination |= TAIL_ELIDED_BIT;
                }
            }
            return Err(fault);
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
        self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        let frame = self.publish_pc(site);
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
        let parent = self.resolved(caller).function();
        let (pc, instruction) = if let Some(site) = JitTrapOrigin::decode(raw) {
            let (pc, call) = parent.checked_instruction(site.caller_pc as usize)?;
            let valid_call = matches!(call.opcode(), Opcode::CallDirect | Opcode::CallInterface)
                || (caller.image == 0 && call.opcode() == Opcode::CallClosure);
            if !valid_call {
                return None;
            }
            let body = if let Some(code) = parent.aot.get() {
                let slot = code.batch.aot_slot(site.body)?;
                self.image.code.direct_target(slot)?.0
            } else {
                BodyIndex::new(site.body)
            };
            let (_, op) = self.image.code.body(body)?.checked_instruction(word)?;
            *origin = FaultOrigin::PrivateScalar {
                body,
                offset: 0,
                word: word as u32,
                tail: false,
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

fn check_stack(frame: usize, remaining: Option<usize>) -> Result<usize, Fault> {
    remaining
        .and_then(|bytes| bytes.checked_sub(POLL_STACK_MARGIN))
        .filter(|&usable| frame != 0 && frame <= usable)
        .ok_or(Fault::NativeStackOverflow)
}

/// Reserve headroom for another synchronous drive as well as the generated
/// callee and its helpers. No Rust frame is charged to the VM bank limit.
pub(super) fn check_native_call_stack(frame: usize) -> Result<(), Fault> {
    let frame = frame
        .checked_add(POLL_STACK_MARGIN)
        .ok_or(Fault::NativeStackOverflow)?;
    check_stack(frame, remaining_stack()).map(|_| ())
}

impl Execution<'_> {
    #[cfg(test)]
    fn jit_banks(&mut self) -> JitBanks {
        let mut banks = JitBanks::default();
        self.refresh_jit_banks(&mut banks);
        banks
    }

    fn refresh_jit_banks(&mut self, banks: &mut JitBanks) {
        banks.literal_base = ptr::null();
        banks.static_roots = self.heap.static_root_bank().cast();
        self.heap.project_callables(banks);
        let frame = *self.scratch.frames.last().expect("admitted native frame");
        let scratch = &mut *self.scratch;
        banks.roots = scratch
            .refs
            .as_mut_ptr()
            .wrapping_add(frame.ref_base as usize)
            .cast();

        banks.scalars = scratch
            .scalars
            .as_mut_ptr()
            .wrapping_add(frame.scalar_base as usize);
        banks.ceiling = self.heap.reservation_ceiling();
        self.heap.project_writable(banks);
    }
}

/// Generated code sees only the JitBanks prefix. Reentry has its own
/// invocation and may move any backing vector.
#[repr(C)]
struct Invocation<'run, 'vm> {
    banks: JitBanks,
    execution: &'run mut Execution<'vm>,
    context: *mut JitVmCtx,
    exit_fp: usize,
    exit_pc: usize,
    stopped: Option<Stopped>,
    #[cfg(feature = "jit-dump")]
    first_call: Option<usize>,
}

struct GuardFloorReset<'a, 'vm> {
    execution: &'a mut Execution<'vm>,
    previous: GuardFloor,
}

impl Drop for GuardFloorReset<'_, '_> {
    fn drop(&mut self) {
        self.execution.scratch.guard_floor = self.previous;
    }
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
            context: ptr::null_mut(),
            exit_fp: 0,
            exit_pc: 0,
            stopped: None,
            #[cfg(feature = "jit-dump")]
            first_call: None,
        }
    }

    fn sync_guards(&mut self) {
        // SAFETY: only an active mapped invocation supplies this pointer.
        if let Some(ctx) = unsafe { self.context.as_mut() } {
            ctx.guard_len = self.execution.scratch.guards.len();
        }
    }

    fn helper(
        &mut self,
        request: Option<Transition>,
        run: impl FnOnce(&mut Execution<'_>, &mut FaultOrigin, bool) -> Result<i32, Fault>,
    ) -> i32 {
        if self.stopped.is_some() {
            return JIT_STATUS_ENGINE_FAULT;
        }
        let mut origin = FaultOrigin::Instruction;
        self.stopped = Some(
            match catch_unwind(AssertUnwindSafe(|| {
                let inputs = mem::take(&mut self.banks.inputs);
                let exit_pc = mem::take(&mut self.exit_pc);
                let status = if exit_pc != 0 {
                    // SAFETY: the tail stub captured this stop before Rust's
                    // prologue. The generated invocation is exclusively lent
                    // to the callback until it returns.
                    let ctx = unsafe { self.context.as_mut() }.ok_or(Fault::InvalidEntry)?;
                    let (site, _stop) = unsafe {
                        self.execution.scratch.suspend_segment(
                            ctx.entry_fp,
                            ctx.stop_pc,
                            self.exit_fp,
                            exit_pc,
                            request.ok_or(Fault::InvalidEntry)?,
                        )?
                    };
                    ctx.stop_epoch = ctx.stop_epoch.saturating_add(1);
                    if self.exit_fp == ctx.entry_fp {
                        let status = run(self.execution, &mut origin, false)?;
                        let frame = self
                            .execution
                            .scratch
                            .frames
                            .last()
                            .ok_or(Fault::InvalidEntry)?;
                        self.execution.publish_pc(frame.pc);
                        status
                    } else {
                        let descendant = site.descendant.is_some();
                        // SAFETY: the matched core owns these stack windows.
                        let status = unsafe {
                            direct::transition(
                                self.execution,
                                ctx,
                                site,
                                inputs,
                                &mut origin,
                                |e, origin| run(e, origin, descendant),
                            )?
                        };
                        ctx.frame_output = 0;
                        status
                    }
                } else {
                    // AOT, standalone test providers and noncollecting polls.
                    if request.is_some() && !self.context.is_null() {
                        return Err(Fault::InvalidEntry);
                    }
                    let status = run(self.execution, &mut origin, false)?;
                    if let Some(frame) = self.execution.scratch.frames.last() {
                        self.execution.publish_pc(frame.pc);
                    }
                    status
                };
                self.sync_guards();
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
    // owner is an old object with REMEMBERED clear. The recorder contains
    // metadata failures, then renewal revokes credit for any lost record.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    unsafe { state.execution.heap.remember_generated(parent) };
    state.execution.heap.renew_leaf(&mut state.banks);
}

/// A miss leaves all initialized banks untouched. No callback, growth
/// or collection can observe an uninitialized object.
unsafe extern "C" fn reserve(runtime: *mut c_void, request: usize) -> *mut u8 {
    // SAFETY: the running invocation lends its allocator exclusively.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    // SAFETY: admission pins this image. Generated code proves storage
    // by type or excludes Host handles, including for captures. It
    // completes initialization before any transfer or safepoint.
    let slot = leaf(state, |state| {
        let e = &mut *state.execution;
        let slot = unsafe {
            e.heap.reserve_native(
                request,
                state.banks.ceiling,
                e.image.image_id(),
                |address| e.image.code.native_target(address),
            )
        };
        e.heap.project_callables(&mut state.banks);
        slot
    });
    #[cfg(feature = "jit-dump")]
    {
        state.banks.reserve_projection = state.banks.projection;
        jit_metrics::record(|c| {
            c.reserves += 1;
            c.misses += usize::from(slot.is_null());
        });
    }
    slot
}

/// Like reserve, but the count chooses the class at execution time. The
/// verified reference operand stays live even in an unpublished child.
unsafe extern "C" fn repeat_ref(runtime: *mut c_void, value: *mut c_void, count: u64) -> *mut u8 {
    // SAFETY: the active invocation owns the heap. The machine caller has
    // excluded Host handles and supplied one transparent root-bank word.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let element = unsafe { ptr::from_ref(&value).cast::<GcSlot>().read() };
    leaf(state, |state| unsafe {
        state
            .execution
            .heap
            .try_repeat_ref(element, count, state.banks.ceiling)
    })
}

unsafe extern "C" fn repeat_scalar(
    runtime: *mut c_void,
    kind: ArrayKind,
    seed: u64,
    count: u64,
) -> *mut u8 {
    // SAFETY: the active invocation lends its heap until the leaf returns.
    // Keep even length and layout rejection inside the loan renewal.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    leaf(state, |state| {
        state
            .execution
            .heap
            .try_repeat_scalar(kind, seed, count, state.banks.ceiling)
    })
}

/// The installed physical kind excludes products. Even an empty Buffer
/// needs a fresh object and the ordinary heap admission.
unsafe extern "C" fn new_buffer(runtime: *mut c_void, kind: ArrayKind, count: u64) -> *mut u8 {
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| c.buffer_attempts = c.buffer_attempts.saturating_add(1));
    // SAFETY: as for reserve. There are no incoming reference edges.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    leaf(state, |state| {
        state
            .execution
            .heap
            .try_new_buffer(kind, count, state.banks.ceiling)
    })
}

/// A logical exit cannot depend on `helper`, which is disabled after a fault.
unsafe extern "C" fn release_guards(runtime: *mut c_void, floor: usize) -> i32 {
    // SAFETY: the exiting machine scope lends its invocation and saved mark.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
        state.execution.release_guards_to(GuardFloor(floor));
        state.sync_guards();
        if state.stopped.is_none() {
            state.execution.heap.renew_leaf(&mut state.banks);
        }
    })) && state.stopped.is_none()
    {
        state.stopped = Some(Stopped::Panic(payload));
    }
    if state.stopped.is_some() {
        JIT_STATUS_ENGINE_FAULT
    } else {
        JIT_STATUS_OK
    }
}

#[cfg(test)]
pub(super) fn check_failed_release(execution: &mut Execution<'_>, floor: GuardFloor) {
    let mut state = Invocation::new(execution.jit_banks(), execution);
    // SAFETY: this scope is deliberately blocked by a temporary above it.
    let status = unsafe { release_guards(ptr::from_mut(&mut state).cast(), floor.0) };
    assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
    assert!(matches!(state.stopped, Some(Stopped::Panic(_))));
    assert_eq!(leaf::<i32>(&mut state, |_| panic!("ran after panic")), 0);
    assert_eq!(
        state.helper(None, |_, _, _| panic!("resumed")),
        JIT_STATUS_ENGINE_FAULT
    );
    let Some(Stopped::Panic(payload)) = state.stopped else {
        unreachable!()
    };
    assert!(
        payload
            .downcast_ref::<String>()
            .is_some_and(|s| s.contains("live temporary above Guard"))
    );
}

/// A sealed same-image edit. The result records commitment, never a managed value.
unsafe extern "C" fn unit_leaf(
    runtime: *mut c_void,
    slot: u32,
    roots: *const *mut c_void,
    args: *const u64,
    floor: usize,
) -> i32 {
    // SAFETY: as for reserve. The pinned image owns this installed slot.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| c.leaves += 1);
    let mapped = !state.context.is_null();
    leaf(state, |state| {
        let e = &mut *state.execution;
        let linked = e.image.native_call(slot);
        let [refs, scalars] = linked.argument_counts;
        // SAFETY: all three operations take a rooted receiver. CopyFrom
        // and Guard take no scalars and can have a null scalar window.
        let roots = unsafe { slice::from_raw_parts(roots.cast::<GcSlot>(), refs) };
        let args = if scalars == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(args, scalars) }
        };
        if roots[0].is_null() {
            return None;
        }
        match &linked.invoker {
            NativeInvoker::Guard(operation) => {
                if !mapped {
                    return None;
                }
                e.try_guard_at(roots[0], *operation, GuardOwner::Machine, GuardFloor(floor))?;
                state.sync_guards();
            }
            NativeInvoker::Buffer(buffer) => {
                // SAFETY: the installed move has access only to these windows.
                unsafe { buffer.move_slots(e.heap, roots, args) }.ok()?;
            }
            NativeInvoker::Array(array) => {
                // SAFETY: both complete tails have the installed element type.
                unsafe { array.move_slots(e.heap, roots, args) }.ok()?;
            }
            _ => return None,
        }
        Some(1)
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

// Complete all heap borrows, including any callable-table projection, inside
// the callback. Both a clean miss and a hit resume with a fresh writable loan.
fn leaf<T: Default>(
    state: &mut Invocation<'_, '_>,
    run: impl FnOnce(&mut Invocation<'_, '_>) -> Option<T>,
) -> T {
    if state.stopped.is_some() {
        return T::default();
    }
    let result = catch_unwind(AssertUnwindSafe(|| run(state)));
    match result {
        Ok(value) => {
            state.execution.heap.renew_leaf(&mut state.banks);
            value.unwrap_or_default()
        }
        Err(panic) => {
            state.stopped = Some(Stopped::Panic(panic));
            T::default()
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
    let Err(fault) = check_execution_cancel(state.execution.cancel) else {
        return JIT_STATUS_OK;
    };
    if raw_site & PollSite::UNFRAMED != 0 {
        // The stopping core records its own origin before unwinding.
        return match site {
            PollSite::Instruction(pc) => JitTrap::Cancelled.status(pc),
            PollSite::ForLoopBackEdge(pc) => JitTrap::CancelledBackEdge.status(pc),
        }
        .unwrap_or(JIT_STATUS_INVALID_RUNTIME);
    }
    state.helper(None, |execution, origin, _| {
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
    // SAFETY: context is either absent (AOT) or lent by this entry.
    let context = unsafe { state.context.as_ref() };
    #[cfg(feature = "jit-dump")]
    if context.is_none_or(|ctx| ctx.entry_fp == state.exit_fp)
        && state.execution.scratch.frames.len() == 1
    {
        state.first_call.get_or_insert(pc);
    }
    let floor = context.map(|ctx| GuardFloor(ctx.guard_floor));
    let Ok(word) = u32::try_from(pc) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    state.helper(
        Some(Transition::Call(word)),
        |execution, origin, descendant| {
            // SAFETY: this PC identifies the verified caller's live scalar window.
            let reply = unsafe { execution.call_from_jit(pc, args, origin, floor, descendant) }?;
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
        },
    )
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
#[cfg(test)]
pub(super) unsafe fn invoke_effect_for_test(
    execution: &mut Execution<'_>,
    pc: usize,
    input: (u16, u64),
) -> i32 {
    let mut banks = execution.jit_banks();
    let scalars = banks.scalars;
    let (slot, value) = input;
    banks.inputs[0] = ScalarWindow {
        base: slot,
        count: 1,
    };
    // SAFETY: the test admits the scalar input in the active frame.
    unsafe { scalars.add(usize::from(slot)).write(value) };
    let mut state = Invocation::new(banks, execution);
    // SAFETY: the test inputs stay live through this callback.
    let status = unsafe { effect::native_effect(ptr::from_mut(&mut state).cast(), pc) };
    assert_eq!(state.banks.inputs, [ScalarWindow::default(); 2]);
    status
}

#[cfg(test)]
mod tests {
    use super::{Fault, Invocation, POLL_STACK_MARGIN, check_stack, leaf, repeat_scalar};
    use crate::{
        code::tests::{calling_product, i32_constant, projection::link_projected, verify},
        heap::arrays::ArrayInit,
        vm::{RuntimeLimits, Vm},
    };
    use kagari_base::cancellation::CancellationToken;
    use kagari_exec::heap::ArrayKind;
    use std::ptr;

    #[test]
    fn committed_leaf_move_revokes_inline_reservation_on_log_failure() {
        let cancel = CancellationToken::default();
        let linked =
            link_projected(verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
        let entry = linked.revision.entry().unwrap();
        let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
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
                let result = leaf(&mut state, |state| {
                    state
                        .execution
                        .heap
                        .array_copy(parent, 0, parent, 1, 1)
                        .ok()?;
                    Some(ptr::from_mut(&mut committed))
                });
                assert_eq!(result, ptr::from_mut(&mut committed));
                assert_eq!(state.banks.ceiling, 0);
                assert!(
                    state
                        .execution
                        .heap
                        .try_repeat_ref(child, 2, state.banks.ceiling)
                        .is_none()
                );
                // Even a warm scalar class cannot bypass the lost dirty record.
                state.banks.heap = ptr::null_mut();
                assert!(
                    repeat_scalar(ptr::from_mut(&mut state).cast(), ArrayKind::I32, 7, 2).is_null()
                );
                assert!(!state.banks.heap.is_null());
                assert_eq!(state.banks.ceiling, 0);
                state.execution.heap.collect(&[parent]).unwrap();
                assert_eq!(state.execution.heap.array_ref(parent, 1), Ok(child));
                assert!(state.execution.jit_banks().ceiling > 0);
            }
        });
    }

    #[test]
    fn machine_stack_admission_requires_a_known_complete_bound() {
        assert!(matches!(
            check_stack(1, None),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(matches!(
            check_stack(0, Some(usize::MAX)),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(matches!(
            check_stack(1, Some(POLL_STACK_MARGIN)),
            Err(Fault::NativeStackOverflow)
        ));
        assert_eq!(check_stack(1, Some(128 * 1024 + 1)).unwrap(), 1);
        assert!(matches!(
            check_stack(usize::MAX, Some(usize::MAX)),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(matches!(
            super::check_native_call_stack(usize::MAX),
            Err(Fault::NativeStackOverflow)
        ));
    }
}
