//! Block parameters and the public Compact entry ABI.
mod abi;
mod access;
mod banks;
mod dispatch;
mod runtime;

use crate::{invalid, plan::Convention};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{check_cancel, guards::Guards},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::{
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
        representation::ValueType,
    },
    jit::{
        BlockParams, EnumOp, EnumPayload, Home, JitBody, JitInstruction, JitSlot, JitTrap,
        JitVmCtx, JumpKind, PollSite, ScalarCondition, ScalarOperand, ScalarTerminator,
    },
    operations::LoopPredicate,
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};
use runtime::Frame;
use std::{
    collections::BTreeMap,
    fmt::{Display, Write},
    mem::offset_of,
};

pub(crate) struct Function<'a> {
    pub(crate) ir: &'a mut String,
    pub(crate) body: &'a JitBody,
    bodies: &'a [Option<JitBody>],
    pub(crate) floats: bool,
    data: String,
    convention: Convention,
    pub(crate) guards: &'a Guards,
    scalar_result: bool,
    frame: Frame<'a>,
    bank_uses: usize,
    lengths: BTreeMap<u32, ScalarOperand>,
}

impl<'a> Function<'a> {
    pub(crate) fn emit(
        ir: &'a mut String,
        index: u32,
        bodies: &'a [Option<JitBody>],
        convention: Convention,
        guards: &'a Guards,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        let body = bodies[index as usize].as_ref().expect("selected LLVM body");
        let mut f = Self {
            ir,
            body,
            bodies,
            floats: false,
            data: String::new(),
            convention,
            guards,
            scalar_result: false,
            frame: Frame::default(),
            bank_uses: 0,
            lengths: BTreeMap::new(),
        };
        if convention == Convention::Core {
            f.begin_core(index, cancel)?;
        } else if convention == Convention::Entry {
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
                        Some(Home::Root(_)) if convention == Convention::Entry => {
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
        if convention == Convention::Unbound || f.frame.has_reply() {
            // Size one result area per caller after seeing every call. Keep
            // the alloca outside loops, including in private scalar callers.
            let body = f.ir.split_off(start);
            if convention == Convention::Unbound {
                f.begin_entry(index, cancel)?;
            } else {
                f.frame.allocate(f.ir);
            }
            f.ir.push_str(&body);
        }
        f.ir.push_str(&f.data);
        if convention == Convention::Core {
            f.adapter(index, cancel)?;
        }
        Ok(f.floats)
    }

    fn scalar_home(&self, id: u32) -> Result<u16, BackendCompileError> {
        let Some(&Home::Scalar(home)) = self.body.ssa.homes.get(id as usize) else {
            return Err(invalid("expected a scalar SSA definition"));
        };
        Ok(home)
    }

    fn carrier(&self, id: u32) -> Result<ValueType, BackendCompileError> {
        let home = self.scalar_home(id)?;
        self.body
            .slots
            .get(home as usize)
            .copied()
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
            JitInstruction::Enum {
                pc,
                dst,
                operation:
                    EnumOp::Construct {
                        tag,
                        payload: EnumPayload::Scalar(args),
                    },
            } => self.scalar_variant(pc, dst, tag, args, cancel)?,
            JitInstruction::Enum {
                dst,
                operation:
                    EnumOp::PairTag {
                        receiver, expected, ..
                    },
                ..
            } => self.pair_tag(dst, receiver, expected)?,
            JitInstruction::Enum {
                pc,
                dst,
                operation:
                    EnumOp::PairPayload {
                        offset,
                        receiver,
                        payload,
                        tag,
                    },
            } => self.pair_payload(pc, dst, receiver, payload, tag, offset)?,
            JitInstruction::Enum {
                pc,
                dst,
                operation:
                    EnumOp::GroupRoot {
                        receiver,
                        payload,
                        tag,
                    },
            } => {
                self.select_payload(pc, receiver, JitSlot::Root(payload), tag)?;
                let value = self.load_root(payload)?;
                self.define_root(dst, &value)?;
            }
            JitInstruction::Numeric {
                pc,
                op,
                dst,
                lhs,
                rhs,
                ..
            } => {
                self.numeric(pc, op, dst, lhs, rhs)?;
            }
            JitInstruction::Literal { pc, .. } | JitInstruction::StaticRoot { pc, .. } => {
                self.effect(pc);
            }
            JitInstruction::Construct(site) => {
                self.window_effect(site.pc as usize, site.args, cancel)?;
            }
            JitInstruction::Concat { pc, args, .. } => self.window_effect(pc, args, cancel)?,
            JitInstruction::Effect { pc, inputs, output } => {
                self.local_effect(pc as usize, &inputs, output)?;
            }
            JitInstruction::ArrayRepeat {
                pc, value, count, ..
            } => {
                self.local_effect(pc, &[value, JitSlot::Scalar(count)], JitSlot::Empty)?;
            }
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
            } => self.field(pc, receiver, layout, transfer)?,
            JitInstruction::Array {
                pc,
                bounds,
                receiver,
                index,
                storage,
                transfer,
            } => self.array(pc, receiver, index, storage, transfer, bounds)?,
            JitInstruction::CopyRoot { dst, src } => {
                let value = self.load_root(src)?;
                self.define_root(dst, &value)?;
            }
            JitInstruction::ClearRoot { dst } => self.define_root(dst, "null")?,
            JitInstruction::StageRoot { dst, src } => self.copy_root(dst, src)?,
            JitInstruction::Direct(ref site) => self.direct(site, cancel)?,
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
            ScalarTerminator::Jump { target, kind } => {
                if EXECUTION_CANCELLATION && let JumpKind::BackEdge(pc) = kind {
                    self.poll(n, PollSite::Instruction(pc));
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
                let domain = match self.carrier(index)? {
                    ValueType::I32 => IntegerType::I32,
                    ValueType::I64 => IntegerType::I64,
                    _ => return Err(invalid("invalid loop carrier")),
                };
                let bits = domain.layout().0;
                self.integer(
                    pc as usize,
                    domain,
                    IntegerBinaryOp::Add,
                    next,
                    ScalarOperand::Slot(index),
                    ScalarOperand::Immediate(step),
                )?;
                let cmp = match predicate {
                    LoopPredicate::Less => "slt",
                    LoopPredicate::NotEqual => "ne",
                };
                writeln!(
                    self.ir,
                    "  %again{n} = icmp {cmp} i{bits} %v{next}, %v{limit}"
                )
                .unwrap();
                if EXECUTION_CANCELLATION {
                    writeln!(
                        self.ir,
                        "  br i1 %again{n}, label %poll{n}, label %e{n}_{exit}\npoll{n}:"
                    )
                    .unwrap();
                    self.poll(n, PollSite::ForLoopBackEdge(pc as usize));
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

    fn poll(&mut self, n: impl Display, site: PollSite) {
        self.site_callback(n, offset_of!(JitVmCtx, poll), site.encode());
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
stop{n}:
  ret i32 %status{n}
resume{n}:"
        )
        .unwrap();
    }

    pub(crate) fn guard(
        &mut self,
        name: &str,
        dst: impl Display,
        trap: JitTrap,
        pc: usize,
    ) -> Result<(), BackendCompileError> {
        writeln!(
            self.ir,
            "  br i1 %{name}{dst}, label %fail_{name}{dst}, label %continue_{name}{dst}
fail_{name}{dst}:"
        )
        .unwrap();
        self.trap(trap, pc)?;
        writeln!(self.ir, "continue_{name}{dst}:").unwrap();
        Ok(())
    }

    pub(crate) fn trap(&mut self, trap: JitTrap, pc: usize) -> Result<(), BackendCompileError> {
        let status = trap
            .status(pc)
            .ok_or_else(|| invalid("unrepresentable fault PC"))?;
        if self.convention == Convention::Core {
            writeln!(self.ir, "  ret {{i64, i32}} {{i64 0, i32 {status}}}").unwrap();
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

pub(crate) fn width(ty: ValueType) -> Result<u32, BackendCompileError> {
    match ty {
        ValueType::I32 | ValueType::Char | ValueType::F32 => Ok(32),
        ValueType::I64 | ValueType::U64 | ValueType::F64 => Ok(64),
        ValueType::Bool | ValueType::Unit => Ok(1),
        _ => Err(BackendCompileError::unsupported(
            "LLVM scalar representation",
        )),
    }
}
