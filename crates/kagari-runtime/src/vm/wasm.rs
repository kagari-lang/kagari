//! Synchronous, actor-owned fixed frames in a common memory32 instance.
//! The selected child borrows only the ABI prefix of one activation.
use super::{
    Execution, Fault, FaultOrigin, Returned, Vm,
    call::{Reply, ScriptCall},
};
use crate::{
    code::{Revision, patch::Binary},
    compact::{
        Update,
        patch::{Error, PatchBase},
    },
    heap::GcSlot,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    abi::{
        native_call::{JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK},
        wasm::{CALL, Context, DEPTH_EXHAUSTED, EFFECT, REMEMBER, RESTART, SIGNAL},
    },
    ids::FunctionRef,
    jit::{JIT_STATUS_TAIL, JitBody},
    protocol_exec::hashing::{self, Part},
};
use std::{
    any::Any,
    collections::HashSet,
    mem, ptr,
    sync::{Arc, Weak},
};

// Keep deep script recursion on the iterative dispatch loop. This is
// a tier selection threshold, independent of the embedder's logical limit.
const COMPILED_DEPTH: usize = 16;

type UnitLeases = Vec<(u32, Weak<dyn Any>)>;
type Select = fn(u32, u64, u32) -> u32;
type Invoke = unsafe fn(u32, u32, u32, u32, u32) -> i32;

#[derive(Clone, Copy)]
struct Driver {
    actor: u32,
    limit: u32,
    select: Select,
    invoke: Invoke,
}

#[derive(Default)]
pub(super) struct State {
    driver: Option<Driver>,
    signal: Option<fn(u32) -> bool>,
    compiled: u64,
    interpreted: u64,
}

// Type erasure lets the embedder observe retirement without keeping a
// definition alive or accessing a Runtime object.
fn units(revision: &Revision) -> impl Iterator<Item = (u64, u32, Weak<dyn Any>)> + '_ {
    revision.code.live_bodies().map(|body| {
        let id = body.id();
        let lease: Weak<dyn Any> = Arc::downgrade(&body.unit) as Weak<dyn Any>;
        (id.image, id.local, lease)
    })
}

impl PatchBase {
    /// Inspect only independently verified supplied definitions. The resulting
    /// executable directory stays private until publication succeeds.
    pub fn prepare_wasm(
        &self,
        bytes: &[u8],
        owner: ModuleIdentity,
        compile: bool,
        cancel: &CancellationToken,
    ) -> Result<(Update, Vec<Option<JitBody>>), Error> {
        let mut bodies = Vec::new();
        let binary = Binary {
            base: &self.0,
            owners: &HashSet::from([owner]),
        };
        let draft = binary.prepare_with(bytes, cancel, |verified| {
            if compile {
                bodies = verified.bodies.project(cancel).unwrap_or_default();
            }
        })?;
        Ok((Update(draft), bodies))
    }
}

impl Update {
    pub fn wasm_units(&self) -> (u64, UnitLeases) {
        let revision = &self.0.next.revision;
        let image = revision.image_id();
        let leases = units(revision)
            .filter_map(|(owner, wire, lease)| (owner == image).then_some((wire, lease)))
            .collect();
        (image, leases)
    }
}

impl State {
    pub(super) fn sample(&self, token: &CancellationToken) {
        if let (Some(driver), Some(sample)) = (self.driver, self.signal)
            && sample(driver.actor)
        {
            token.cancel();
        }
    }
}

impl Vm {
    #[cfg(feature = "cancellation")]
    pub(crate) fn wasm_signal(&mut self, sample: fn(u32) -> bool) {
        self.actor_data.1.signal = Some(sample);
    }

    pub(crate) fn wasm_units(&self) -> impl Iterator<Item = (u64, u32, Weak<dyn Any>)> + '_ {
        units(&self.view.revision)
    }

    pub(crate) fn install_wasm(
        &mut self,
        actor: u32,
        limit: u32,
        select: Select,
        invoke: Invoke,
    ) -> u64 {
        self.actor_data.1 = State {
            driver: Some(Driver {
                actor,
                limit,
                select,
                invoke,
            }),
            ..State::default()
        };
        self.view.revision.image_id()
    }

    pub(crate) fn wasm_entries(&self) -> (u64, u64) {
        (self.actor_data.1.compiled, self.actor_data.1.interpreted)
    }
}

#[repr(C)]
struct Activation<'a, 'vm> {
    context: Context,
    execution: &'a mut Execution<'vm>,
    fault: Option<(Fault, FaultOrigin)>,
}

impl Activation<'_, '_> {
    fn refresh(&mut self) {
        let (roots, scalars) = self.execution.fixed_window();
        self.context.roots = roots as u32;
        self.context.scalars = scalars as u32;
    }

    fn transfer(&mut self, pc: usize, kind: u32, origin: &mut FaultOrigin) -> Result<i32, Fault> {
        let execution = &mut *self.execution;
        let frame = *execution.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        let (at, op) = execution
            .body(frame)
            .checked_instruction(pc)
            .ok_or(Fault::InvalidEntry)?;
        match kind {
            EFFECT => execution.run_jit_effect(pc, origin, &mut ptr::null())?,
            CALL | RESTART => {
                // A retained caller may now target a replacement. Only
                // poll here if this edge can actually reuse the frame.
                if kind == RESTART
                    && frame.image == 0
                    && op.is_self_tail()
                    && frame.plain_caller_return()
                    && execution.scratch.guard_mark() == execution.scratch.guard_floor
                {
                    let slot = FunctionRef::new(op.script_target() as usize);
                    let outgoing = op.b();
                    let target =
                        ScriptCall::direct(execution.image, slot).ok_or(Fault::InvalidEntry)?;
                    if target.index == frame.body {
                        execution.publish_pc(at);
                        execution.check_cancel()?;
                        execution
                            .restart_self_tail(frame, target.body, target.index, outgoing, false)
                            .ok_or(Fault::InvalidEntry)?;
                        return Ok(JIT_STATUS_TAIL);
                    }
                }
                let floor = execution.scratch.guard_floor;
                // SAFETY: the producer has staged both complete windows at
                // this verified PC. The call helper publishes Suspended and
                // owns the sole cancellation poll at the transfer.
                let reply = unsafe {
                    execution.call_from_jit(pc, ptr::null(), origin, Some(floor), false)
                }?;
                self.context.reply = match reply {
                    Some(Reply::Value(Returned::Scalar(bits))) => bits,
                    Some(Reply::Value(Returned::Unit | Returned::Ref(_))) => 0,
                    _ => return Err(Fault::InvalidEntry),
                };
            }
            _ => return Err(Fault::InvalidEntry),
        }
        let current = *execution.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        execution.publish_pc(current.pc);
        self.refresh();
        Ok(JIT_STATUS_OK)
    }
}

/// # Safety
/// Only the sealed producer may lend its active context. The remembered
/// parent is the owner of a store that has already committed.
#[unsafe(no_mangle)]
unsafe extern "C" fn kagari_transfer(ctx: u32, arg: u32, kind: u32) -> i32 {
    // SAFETY: each entry independently loans this stack record. No borrow
    // of it remains in the calling code until the child returns.
    let active = unsafe { &mut *(ctx as *mut Activation<'_, '_>) };
    if active.fault.is_some() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    if kind == SIGNAL {
        active
            .execution
            .actor_data
            .1
            .sample(active.execution.cancel);
        return JIT_STATUS_OK;
    }
    if kind == REMEMBER {
        // SAFETY: this noncollecting callback follows the committed card write.
        unsafe { active.execution.heap.remember_generated(arg as *mut u8) };
        return JIT_STATUS_OK;
    }
    let mut origin = FaultOrigin::Instruction;
    match active.transfer(arg as usize, kind, &mut origin) {
        Ok(status) => status,
        Err(fault) => {
            active.fault = Some((fault, origin));
            JIT_STATUS_ENGINE_FAULT
        }
    }
}

// A table entry can explicitly decline before executing any operation.
// This trampoline touches neither the borrowed window nor the output.
const INTERPRET: i32 = 9;

#[unsafe(no_mangle)]
extern "C" fn kagari_interpret(_: u32, _: u32, _: u32) -> i32 {
    INTERPRET
}

impl Execution<'_> {
    pub(super) fn wasm_enabled(&self) -> bool {
        self.actor_data.1.driver.is_some()
    }

    pub(super) fn check_wasm_depth(&self) -> Result<(), Fault> {
        if self
            .actor_data
            .1
            .driver
            .is_some_and(|driver| self.scratch.frames.len() >= driver.limit as usize)
        {
            return Err(Fault::StackOverflow);
        }
        Ok(())
    }

    #[inline(never)]
    pub(super) fn invoke_wasm(&mut self, origin: &mut FaultOrigin) -> Result<Option<Reply>, Fault> {
        let Some(driver) = self.actor_data.1.driver else {
            return Ok(None);
        };
        let depth = self.scratch.frames.len();
        if depth > driver.limit as usize {
            return Err(Fault::StackOverflow);
        }
        let frame = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        let lease = self.resolved(frame).capture();
        let body = lease.body.function();
        let id = lease.body.id();
        let slot = if depth > COMPILED_DEPTH
            || body.is_async
            || body.entry_pc != frame.pc
            || body.boundary.is_some()
        {
            0
        } else {
            (driver.select)(driver.actor, id.image, id.local)
        };
        if slot == 0 {
            self.actor_data.1.interpreted = self.actor_data.1.interpreted.saturating_add(1);
            return Ok(None);
        }
        body.lease_literals(self.heap)?;
        self.enter_native_window(frame, body)?;
        let mark = self.scratch.guard_mark();
        let previous = mem::replace(&mut self.scratch.guard_floor, mark);
        let mut out = [0u64; 4];
        let mut active = Activation {
            context: Context {
                depth: (depth - 1) as u32,
                limit: driver.limit,
                cancel: self.cancel.flag() as u32,
                return_pc: u32::MAX,
                ..Context::default()
            },
            execution: self,
            fault: None,
        };
        active.refresh();
        let args = active.context.scalars;
        let ctx = ptr::from_mut(&mut active) as u32;
        // SAFETY: installed by the trusted embedder. No bank borrow crosses
        // the synchronous invocation. An engine trap destroys the instance.
        let status =
            unsafe { (driver.invoke)(driver.actor, slot, ctx, args, out.as_mut_ptr() as u32) };
        active.execution.release_guards_to(mark);
        active.execution.scratch.guard_floor = previous;
        let counters = &mut active.execution.actor_data.1;
        if status == INTERPRET && active.fault.is_none() {
            // The trampoline has consumed nothing. A component frame
            // exported all inputs into Compact cells before shrinking
            // its banks. Restore the VM suffix before import_inputs.
            if body.values.is_some() {
                let [refs, scalars] = frame.bank_ends(body)?;
                let scratch = &mut active.execution.scratch;
                scratch.refs.resize(refs, GcSlot::NULL);
                scratch.scalars.expose(scalars);
                *scratch.frames.last_mut().ok_or(Fault::InvalidEntry)? = frame;
            }
            counters.interpreted = counters.interpreted.saturating_add(1);
            return Ok(None);
        }
        counters.compiled = counters.compiled.saturating_add(1);
        if let Some((fault, at)) = active.fault {
            *origin = at;
            return Err(fault);
        }
        if active.context.depth as usize != depth - 1 || active.context.origin != 0 {
            return Err(Fault::InvalidEntry);
        }
        match status {
            JIT_STATUS_OK => active
                .execution
                .return_from_jit(body, active.context.return_pc as usize, out)
                .map(Some),
            DEPTH_EXHAUSTED => Err(Fault::StackOverflow),
            _ => Err(active.execution.fixed_fault(status, origin)),
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn kagari_hash_scalar(tag: u64, bits: u64) -> u64 {
    hashing::single(match tag {
        0 => Part::Unit,
        1 => Part::Bool(bits != 0),
        2 => Part::I32(bits as i32),
        3 => Part::I64(bits as i64),
        4 => Part::U64(bits),
        _ => unreachable!("unverified scalar hash"),
    })
}

#[unsafe(no_mangle)]
extern "C" fn kagari_f32_rem(x: f32, y: f32) -> f32 {
    x % y
}

#[unsafe(no_mangle)]
extern "C" fn kagari_f64_rem(x: f64, y: f64) -> f64 {
    x % y
}
