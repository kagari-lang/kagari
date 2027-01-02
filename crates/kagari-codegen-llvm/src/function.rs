//! Block parameters and the public Compact entry ABI.
mod abi;
mod banks;
mod dispatch;
mod emit;
mod installed;
mod memory;
mod runtime;

use crate::invalid;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        check_cancel,
        graph::{Graph, Poll},
        guards::{BranchChange, Guards},
        physical::{
            access,
            call::{self, Offline},
            enumeration, numeric, width,
        },
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::ValueType},
    jit::{
        BlockParams, FieldShape, Home, JitBody, JitInstruction, JitSlot, JitTrap, JitVmCtx,
        PollSite, ScalarCondition, ScalarOperand, ScalarTerminator,
    },
    operations::LoopPredicate,
};

use runtime::Frame;
use std::{
    collections::BTreeMap,
    fmt::{Display, Write},
    mem::offset_of,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Public,
    General,
    Current,
}

pub(crate) struct Function<'a> {
    pub(crate) ir: &'a mut String,
    pub(crate) body: &'a JitBody,
    bodies: &'a [Option<JitBody>],
    has_polls: bool,
    pub(crate) floats: bool,
    data: String,
    placement: Offline<'a>,
    pub(crate) guards: &'a Guards,
    scalar_result: bool,
    frame: Frame<'a>,
    bank_uses: usize,
    lengths: BTreeMap<u32, ScalarOperand>,
    entry: Entry,
    requires_core: bool,
    // A recoverable field load gives its fast definition a private name.
    // The continuation joins it with the refreshed Runtime bank value.
    recovering: bool,
    fresh: usize,
}

impl<'a> Function<'a> {
    pub(crate) fn emit(
        ir: &'a mut String,
        index: u32,
        graph: &'a Graph<'_>,
        placement: Offline<'a>,
        entry: Entry,
        requires_core: bool,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        let bodies = graph.bodies();
        let body = bodies[index as usize].as_ref().expect("selected LLVM body");
        let facts = graph.analysis(index as usize).expect("selected SSA");
        let mut f = Self {
            has_polls: facts.has_polls,
            ir,
            body,
            bodies,
            floats: false,
            data: String::new(),
            placement,
            guards: &facts.guards,
            scalar_result: false,
            frame: Frame::default(),
            bank_uses: 0,
            lengths: BTreeMap::new(),
            entry,
            requires_core,
            recovering: false,
            fresh: 0,
        };
        if f.placement.core.is_some() {
            f.begin_core(index, cancel)?;
        } else if !f.placement.physical {
            f.begin_entry(index, cancel)?;
        }
        let start = f.ir.len();
        writeln!(f.ir, "  br label %b0").unwrap();
        for (n, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            writeln!(f.ir, "b{n}:").unwrap();
            if let Some(join) = block.parameters.get(&body.ssa.joins) {
                for (dst, inputs) in join.columns() {
                    check_cancel(cancel)?;
                    match body.ssa.homes.get(dst as usize) {
                        Some(Home::Local(_)) | Some(Home::Root(_))
                            if !f.placement.physical
                                || matches!(body.ssa.homes[dst as usize], Home::Local(_)) =>
                        {
                            write!(f.ir, "  %v{dst} = phi ptr ").unwrap();
                        }
                        // A published path wrote the common home. Outgoing
                        // window joins always refer to staged arguments.
                        Some(Home::Root(_) | Home::RootWindow(_)) => continue,
                        _ => {
                            let ty = width(f.carrier(dst)?)?;
                            write!(f.ir, "  %v{dst} = phi i{ty} ").unwrap();
                        }
                    }
                    for (i, (&from, value)) in join.predecessors().iter().zip(inputs).enumerate() {
                        check_cancel(cancel)?;
                        if i != 0 {
                            f.ir.push_str(", ");
                        }
                        if from == BlockParams::ENTRY {
                            write!(f.ir, "[ %v{value}, %entry ]").unwrap();
                        } else {
                            write!(f.ir, "[ %v{value}, %e{from}_{n} ]").unwrap();
                        }
                    }
                    f.ir.push('\n');
                }
            }
            for op in &block.instructions {
                check_cancel(cancel)?;
                f.operation(op, cancel)?;
            }
            f.terminate(n, &block.terminator, cancel)?;
        }
        writeln!(f.ir, "}}").unwrap();
        if f.placement.physical || f.frame.has_reply() {
            // Size one result area per caller after seeing every call. Keep
            // the alloca outside loops, including in private scalar callers.
            let body = f.ir.split_off(start);
            if f.placement.physical {
                f.begin_entry(index, cancel)?;
            } else {
                f.frame.allocate(f.ir);
            }
            f.ir.push_str(&body);
        }
        // General and current forms share the same immutable selection data.
        if entry != Entry::Current {
            f.ir.push_str(&f.data);
        }
        if f.placement.core.is_some() {
            f.adapter(index, cancel)?;
        }
        Ok(f.floats)
    }

    // Labels and SSA names share one LLVM local namespace. A single
    // bytecode operation may require several of each.
    fn next_id(&mut self) -> usize {
        let id = self.fresh;
        self.fresh += 1;
        id
    }

    fn scalar_home(&self, id: u32) -> Result<u16, BackendCompileError> {
        let Some(&Home::Scalar(home)) = self.body.ssa.homes.get(id as usize) else {
            return Err(invalid("expected a scalar SSA definition"));
        };
        Ok(home)
    }

    fn carrier(&self, id: u32) -> Result<ValueType, BackendCompileError> {
        self.body
            .value_type(id)
            .ok_or_else(|| invalid("missing scalar slot"))
    }

    fn operation(
        &mut self,
        op: &JitInstruction,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *op {
            JitInstruction::Constant { dst, bits } => {
                let ty = width(self.carrier(dst)?)?;
                writeln!(self.ir, "  %v{dst} = add i{ty} 0, {}", bits as i64).unwrap();
            }
            JitInstruction::Copy { dst, src } => {
                let ty = width(self.carrier(dst)?)?;
                writeln!(self.ir, "  %v{dst} = add i{ty} 0, %v{src}").unwrap();
            }
            JitInstruction::Enum { pc, dst, operation } => {
                enumeration::emit(self, pc, dst, operation, cancel)?
            }
            JitInstruction::Hash { dst, src, kind } => numeric::hash(self, dst, src, kind)?,
            JitInstruction::Numeric {
                pc,
                op,
                dst,
                lhs,
                rhs,
                ..
            } => {
                numeric::emit(self, pc, op, dst, lhs, rhs)?;
            }
            JitInstruction::Literal { pc, .. } | JitInstruction::StaticRoot { pc, .. } => {
                self.effect(pc);
            }
            JitInstruction::Allocate(ref allocation) => {
                let site = allocation.site;
                self.window_effect(site.pc as usize, site.args, cancel)?;
            }
            JitInstruction::Equal {
                pc,
                dst,
                left,
                right,
                text,
                invert,
            } => {
                if text {
                    self.local_effect(
                        pc,
                        &[JitSlot::Root(left), JitSlot::Root(right)],
                        JitSlot::Scalar(dst),
                    )?;
                } else {
                    let lhs = self.load_root(left)?;
                    let rhs = self.load_root(right)?;
                    let pred = if invert { "ne" } else { "eq" };
                    writeln!(self.ir, "  %v{dst} = icmp {pred} ptr {lhs}, {rhs}").unwrap();
                }
            }
            JitInstruction::Primitive {
                pc,
                ref kind,
                args,
                result,
            } => self.installed(pc, kind, args, result)?,
            JitInstruction::Dispatch(ref group) => self.callback(group.call, cancel)?,
            // Only a total private scalar decision can bypass the residual
            // call. The successful expansion owns its separate poll.
            JitInstruction::Probe {
                ref call,
                view: None,
            } if !self.placement.physical && call.captures.is_none() => {
                self.direct(call, false, cancel)?;
            }
            JitInstruction::Construct(site) => {
                self.window_effect(site.pc as usize, site.args, cancel)?;
            }
            JitInstruction::Concat { pc, args, .. } => self.window_effect(pc, args, cancel)?,
            JitInstruction::Effect { pc, inputs, output } => {
                self.local_effect(pc as usize, &inputs, output)?;
            }
            JitInstruction::ArrayRepeat {
                pc,
                storage,
                value,
                count,
                dst,
                ..
            } => access::repeat(self, pc, dst, storage, value, count)?,
            JitInstruction::BindArrayLength { root, length } => {
                // The binding names the reaching definition. Its count
                // survives collection even when the physical root moves.
                self.lengths.insert(root, length);
            }
            JitInstruction::Field {
                pc,
                receiver,
                layout,
                transfer,
                ..
            } => {
                self.recovering =
                    matches!(layout.shape, FieldShape::Variant(_)) && !self.guards.selected(pc);
                access::field(self, pc, receiver, layout, transfer)?;
                self.recovering = false;
            }
            JitInstruction::ProductArray {
                pc,
                receiver,
                index,
                ref layout,
                ref transfer,
            } => access::product(self, pc, receiver, index, layout, transfer)?,
            JitInstruction::Array {
                pc,
                receiver,
                index,
                storage,
                transfer,
            } => access::array(self, pc, receiver, index, storage, transfer)?,
            JitInstruction::CopyRoot { dst, src } => {
                let value = self.load_root(src)?;
                self.define_root(dst, &value)?;
            }
            JitInstruction::ClearRoot { dst } => self.define_root(dst, "null")?,
            JitInstruction::StageRoot { dst, src } => self.copy_root(dst, src)?,
            JitInstruction::Poll { pc } => {
                if let Some(site) = Poll::Call(pc).enabled() {
                    let n = self.next_id();
                    self.poll(format_args!("op{n}"), site)?;
                }
            }
            JitInstruction::Direct(ref site) => self.direct(site, true, cancel)?,
            JitInstruction::Call(site) => self.callback(site, cancel)?,
            _ => return Err(BackendCompileError::unsupported("LLVM operation")),
        }
        Ok(())
    }

    fn terminate(
        &mut self,
        n: usize,
        term: &ScalarTerminator,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *term {
            ScalarTerminator::Return { pc, value } => self.return_value(n, pc, value)?,
            ScalarTerminator::Trap { pc } => self.trap(JitTrap::Trap, pc)?,
            ScalarTerminator::Jump { target, .. } => {
                if let Some(site) = Poll::edge(term).and_then(Poll::enabled) {
                    self.poll(n, site)?;
                }
                writeln!(self.ir, "  br label %e{n}_{target}").unwrap();
            }
            ScalarTerminator::Branch { condition, yes, no } => {
                let test = match condition {
                    ScalarCondition::Truthy(id) => format!("%v{id}"),
                    ScalarCondition::EqualI32 { lhs, rhs } => {
                        writeln!(self.ir, "  %test{n} = icmp eq i32 %v{lhs}, %v{rhs}").unwrap();
                        format!("%test{n}")
                    }
                    ScalarCondition::LessI32 { lhs, rhs } => {
                        writeln!(
                            self.ir,
                            "  %test{n} = icmp slt i32 %v{lhs}, {}",
                            operand(rhs)
                        )
                        .unwrap();
                        format!("%test{n}")
                    }
                };
                let (test, yes, no) =
                    self.guards
                        .branch(n, test, yes, no, |test, change| match change {
                            BranchChange::Invert => {
                                writeln!(self.ir, "  %invert{n} = xor i1 {test}, true").unwrap();
                                format!("%invert{n}")
                            }
                            BranchChange::Constant(value) => value.to_string(),
                        });
                writeln!(
                    self.ir,
                    "  br i1 {test}, label %e{n}_{yes}, label %e{n}_{no}"
                )
                .unwrap();
            }
            ScalarTerminator::Switch {
                slot,
                ref cases,
                default,
            } => return self.switch(n, slot, cases, default, cancel),
            ScalarTerminator::Select(ref table) => self.selection(n, table, cancel)?,
            ScalarTerminator::ForLoop {
                predicate,
                pc,
                index,
                next,
                limit,
                step,
                back,
                exit,
            } => {
                let bits = numeric::step(self, pc as usize, index, next, step)?;
                let cmp = match predicate {
                    LoopPredicate::Less => "slt",
                    LoopPredicate::NotEqual => "ne",
                };
                writeln!(
                    self.ir,
                    "  %again{n} = icmp {cmp} i{bits} %v{next}, %v{limit}"
                )
                .unwrap();
                if let Some(site) = Poll::edge(term).and_then(Poll::enabled) {
                    writeln!(
                        self.ir,
                        "  br i1 %again{n}, label %poll{n}, label %e{n}_{exit}\npoll{n}:"
                    )
                    .unwrap();
                    self.poll(n, site)?;
                    writeln!(self.ir, "  br label %e{n}_{back}").unwrap();
                } else {
                    writeln!(
                        self.ir,
                        "  br i1 %again{n}, label %e{n}_{back}, label %e{n}_{exit}"
                    )
                    .unwrap();
                }
            }
            _ => return Err(BackendCompileError::unsupported("LLVM control transfer")),
        }
        // Keep one stable phi predecessor per projected edge, even after
        // overflow exits, polls and two outcomes with the same destination.
        let mut previous = None;
        for to in term.successors() {
            if previous != Some(to) {
                self.edge(n, to);
                previous = Some(to);
            }
        }
        Ok(())
    }

    fn edge(&mut self, n: usize, to: usize) {
        writeln!(self.ir, "e{n}_{to}:\n  br label %b{to}").unwrap();
    }

    fn poll(&mut self, n: impl Display, site: PollSite) -> Result<(), BackendCompileError> {
        let mut encoded = site.encode().ok_or_else(|| {
            BackendCompileError::unsupported("native poll origin is out of range")
        })?;
        if self.placement.core.is_some() {
            encoded |= PollSite::UNFRAMED;
        }
        writeln!(
            self.ir,
            "  %signal{n} = load atomic i8, ptr %cancel_flag monotonic, align 1
  %requested{n} = icmp ne i8 %signal{n}, 0
  br i1 %requested{n}, label %slow{n}, label %run{n}, !prof !17
slow{n}:"
        )
        .unwrap();
        self.site_callback(&n, offset_of!(JitVmCtx, poll), encoded);
        writeln!(self.ir, "  br label %run{n}\nrun{n}:").unwrap();
        Ok(())
    }

    fn effect(&mut self, pc: usize) {
        self.site_callback(format_args!("effect{pc}"), offset_of!(JitVmCtx, effect), pc);
    }

    fn site_callback(&mut self, n: impl Display, offset: usize, site: usize) {
        writeln!(
            self.ir,
            "  %addr{n} = getelementptr i8, ptr %ctx, i64 {offset}
  %callback{n} = load ptr, ptr %addr{n}
  %status{n} = call i32 %callback{n}(ptr %runtime, i64 {site})
  %ok{n} = icmp eq i32 %status{n}, {JIT_STATUS_OK}
  br i1 %ok{n}, label %resume{n}, label %stop{n}
stop{n}:"
        )
        .unwrap();
        if self.placement.core.is_some() {
            let failure = call::FAILURE;
            writeln!(
                self.ir,
                "  %wide{n} = zext i32 %status{n} to i64
  %statusbits{n} = shl i64 %wide{n}, 32
  %failure{n} = or i64 %statusbits{n}, {failure}
  %failedpair{n} = insertvalue {{i64, i64}} zeroinitializer, i64 %failure{n}, 1
  ret {{i64, i64}} %failedpair{n}"
            )
            .unwrap();
        } else {
            writeln!(self.ir, "  ret i32 %status{n}").unwrap();
        }
        writeln!(self.ir, "resume{n}:").unwrap();
    }

    pub(crate) fn trap(&mut self, trap: JitTrap, pc: usize) -> Result<(), BackendCompileError> {
        let status = trap
            .status(pc)
            .ok_or_else(|| invalid("unrepresentable fault PC"))?;
        if self.placement.core.is_some() {
            let failure = call::failure(status);
            writeln!(self.ir, "  ret {{i64, i64}} {{i64 0, i64 {failure}}}").unwrap();
        } else {
            writeln!(self.ir, "  ret i32 {status}").unwrap();
        }
        Ok(())
    }
}

pub(crate) fn operand(value: ScalarOperand) -> String {
    match value {
        ScalarOperand::Slot(id) => format!("%v{id}"),
        ScalarOperand::Immediate(bits) => bits.to_string(),
    }
}

#[cfg(test)]
mod tests;
