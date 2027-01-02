//! Integer bit carriers stay in typed locals. Temporary locals live only
//! through one physical operation and are reused at the next instruction.
use crate::{
    abi::{self, mem},
    invalid, structure,
};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        check_cancel,
        graph::{Analysis, Poll},
        guards::Guards,
        physical::{Emit, call, numeric, width},
    },
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::abi::wasm::{DEPTH_EXHAUSTED, SIGNAL};
use kagari_exec::jit::{
    DirectCall, JitBody, JitInstruction as Op, JitSlot, JitTrap, JitTrapOrigin, PollSite,
};
use wasm_encoder::{BlockType, Encode, Function, Instruction as I, MemArg, ValType};

// Core implementation limits also enforced by wasmparser. Decline only
// the current candidate, including its local declarations in the byte bound.
const MAX_BODY_BYTES: usize = 7_654_321;
const MAX_LOCALS: usize = 50_000;
const MAX_PARAMS: usize = 1_000;

#[derive(Clone, Copy)]
pub(super) struct Reg {
    pub id: u32,
    pub bits: u32,
}

fn wasm(bits: u32) -> ValType {
    if bits == 64 {
        ValType::I64
    } else {
        ValType::I32
    }
}

pub(super) struct Lower<'a> {
    pub banked: bool,
    pub body: &'a JitBody,
    pub guards: &'a Guards,
    bodies: &'a [Option<JitBody>],
    cores: &'a [Option<u32>],
    code: Vec<u8>,
    pub depth: u32,
    pub state: u32,
    pub payload: u32,
    pub control: u32,
    temps: [u32; 2],
    peak: u32,
    pub cancel: &'a CancellationToken,
    pub targets: Vec<Option<(u32, Option<i32>)>>,
}

impl<'a> Lower<'a> {
    pub fn build(
        body: &'a JitBody,
        facts: &'a Analysis,
        bodies: &'a [Option<JitBody>],
        cores: &'a [Option<u32>],
        dispatcher: bool,
        banked: bool,
        cancel: &'a CancellationToken,
    ) -> Result<(Function, Vec<ValType>), Error> {
        // Reserve room for the private prefix and scratch under the Core
        // Wasm implementation limits on parameters and locals.
        if body.param_count > MAX_PARAMS - 2 || body.ssa.homes.len() > MAX_LOCALS {
            return Err(Error::unsupported("Wasm local or parameter limit"));
        }
        let mut types = vec![ValType::I32; 2];
        for i in 0..body.ssa.homes.len() {
            if banked && body.root_type(i as u32).is_some() {
                types.push(ValType::I32);
                continue;
            }
            let ty = body
                .value_type(i as u32)
                .ok_or_else(|| Error::unsupported("managed SSA home"))?;
            types.push(wasm(width(ty)?));
        }
        let state = types.len() as u32;
        let mut f = Self {
            banked,
            body,
            guards: &facts.guards,
            bodies,
            cores,
            cancel,
            code: Vec::new(),
            depth: 0,
            state,
            payload: state + 1,
            control: state + 2,
            temps: [0; 2],
            peak: 0,
            targets: vec![None; body.blocks.len()],
        };
        f.prologue();
        f.open(I::Block(BlockType::Empty))?;
        let nodes = if dispatcher {
            Vec::new()
        } else {
            structure::derive(facts, cancel)?
        };
        let restart = banked
            && body.blocks.iter().any(|b| {
                b.instructions
                    .iter()
                    .any(|op| matches!(op, Op::Call(site) if site.self_tail))
            });
        if restart {
            f.open(I::Loop(BlockType::Empty))?;
            f.ops([I::I32Const(0), I::LocalSet(state)]);
        }
        f.flow(&nodes)?;
        if restart {
            f.end();
        }
        f.end();
        f.adjust(-1);
        f.ops([I::LocalGet(f.payload), I::LocalGet(f.control), I::End]);
        if state + 3 + f.peak * 2 > MAX_LOCALS as u32 {
            return Err(Error::unsupported("Wasm temporary limit"));
        }
        types.extend([ValType::I32, ValType::I64, ValType::I64]);
        for _ in 0..f.peak {
            types.extend([ValType::I32, ValType::I64]);
        }
        let locals = types.split_off(body.param_count + 2);
        let mut core = Function::new_with_locals_types(locals);
        if core.byte_len() + f.code.len() > MAX_BODY_BYTES {
            return Err(Error::unsupported("Wasm body size limit"));
        }
        core.raw(f.code);
        Ok((core, types))
    }

    pub fn op(&mut self, i: I<'_>) {
        i.encode(&mut self.code);
    }

    pub fn ops<'b>(&mut self, ops: impl IntoIterator<Item = I<'b>>) {
        for i in ops {
            self.op(i);
        }
    }

    pub fn open(&mut self, op: I<'_>) -> Result<(), Error> {
        if self.depth >= 1024 {
            return Err(Error::unsupported("Wasm nesting budget"));
        }
        self.depth += 1;
        self.op(op);
        Ok(())
    }

    pub fn end(&mut self) {
        self.depth -= 1;
        self.op(I::End);
    }

    pub fn save(&mut self, bits: u32) -> Reg {
        let lane = usize::from(bits == 64);
        let id = self.state + 3 + 2 * self.temps[lane] + lane as u32;
        self.temps[lane] += 1;
        self.peak = self.peak.max(self.temps[lane]);
        self.op(I::LocalSet(id));
        Reg { id, bits }
    }

    fn prologue(&mut self) {
        // Rejected entries have no depth to restore. Every admitted
        // transfer, including propagated failures, exits via the same block.
        self.ops([
            I::LocalGet(0),
            I::I32Load(mem(abi::CALL_DEPTH)),
            I::LocalGet(0),
            I::I32Load(mem(abi::DEPTH_LIMIT)),
            I::I32GeU,
            I::If(BlockType::Empty),
            I::I64Const(0),
            I::I64Const(call::failure(DEPTH_EXHAUSTED) as i64),
            I::Return,
            I::End,
        ]);
        self.adjust(1);
    }

    fn adjust(&mut self, delta: i32) {
        self.ops([
            I::LocalGet(0),
            I::LocalGet(0),
            I::I32Load(mem(abi::CALL_DEPTH)),
            I::I32Const(delta),
            I::I32Add,
            I::I32Store(mem(abi::CALL_DEPTH)),
        ]);
    }

    pub fn exit(&mut self, control: u64) {
        self.ops([
            I::LocalSet(self.payload),
            I::I64Const(control as i64),
            I::LocalSet(self.control),
            I::Br(self.depth - 1),
        ]);
    }

    pub fn fault(&mut self, pc: usize, trap: JitTrap) -> Result<(), Error> {
        let status = trap
            .status(pc)
            .ok_or_else(|| invalid("unrepresentable trap PC"))?;
        self.op(I::I64Const(0));
        self.exit(call::failure(status));
        Ok(())
    }

    pub fn poll(&mut self, poll: Option<Poll>) -> Result<(), Error> {
        if let Some(site) = poll.and_then(Poll::enabled) {
            let trap = match site {
                PollSite::Instruction(_) => JitTrap::Cancelled,
                PollSite::ForLoopBackEdge(_) => JitTrap::CancelledBackEdge,
            };
            let pc = site
                .word()
                .ok_or_else(|| invalid("unrepresentable poll PC"))?;
            if self.banked {
                self.ops([
                    I::LocalGet(0),
                    I::I32Const(0),
                    I::I32Const(SIGNAL as i32),
                    I::Call(abi::LEAVES),
                    I::Drop,
                ]);
            }
            self.ops([
                I::LocalGet(0),
                I::I32Load(mem(abi::CANCEL_FLAG)),
                I::I32Load8U(MemArg { align: 0, ..mem(0) }),
            ]);
            self.open(I::If(BlockType::Empty))?;
            self.fault(pc as usize, trap)?;
            self.end();
        }
        Ok(())
    }

    pub fn check_budget(&self) -> Result<(), Error> {
        check_cancel(self.cancel)?;
        if self.code.len() > MAX_BODY_BYTES {
            return Err(Error::unsupported("Wasm body size limit"));
        }
        Ok(())
    }

    pub fn instructions(&mut self, id: usize) -> Result<(), Error> {
        for op in &self.body.blocks[id].instructions {
            self.check_budget()?;
            self.temps = [0; 2];
            if self.banked
                && !matches!(
                    op,
                    Op::Constant { .. }
                        | Op::Copy { .. }
                        | Op::Hash { .. }
                        | Op::Numeric { .. }
                        | Op::Poll { .. }
                )
            {
                self.banked_op(op)?;
                continue;
            }
            self.poll(Poll::before(op))?;
            match *op {
                Op::Constant { dst, bits } => {
                    let (ty, reg) = self.scalar(dst)?;
                    let value = self.int(reg.bits, bits as i64);
                    self.define(dst, ty, value)?;
                }
                Op::Copy { dst, src } => {
                    let (ty, v) = self.scalar(src)?;
                    self.define(dst, ty, v)?;
                }
                Op::Hash { dst, src, kind } => numeric::hash(self, dst, src, kind)?,
                Op::Numeric {
                    pc,
                    op,
                    dst,
                    lhs,
                    rhs,
                } => numeric::emit(self, pc, op, dst, lhs, rhs)?,
                Op::Direct(ref site) => self.direct(site)?,
                Op::Poll { .. } => {}
                _ => return Err(Error::unsupported("non-scalar instruction")),
            }
        }
        self.temps = [0; 2];
        Ok(())
    }

    fn direct(&mut self, site: &DirectCall) -> Result<(), Error> {
        let child = self
            .bodies
            .get(site.target)
            .and_then(Option::as_ref)
            .ok_or_else(|| Error::unsupported("missing private callee"))?;
        let args = site.args.scalars;
        if site.captures.is_some() || site.args.roots != 0 || child.group_result.is_some() {
            return Err(Error::unsupported("non-scalar handoff"));
        }
        let core = self.cores[site.target].ok_or_else(|| Error::unsupported("recursive call"))?;
        let values = self
            .body
            .ssa
            .operands
            .get(args.first as usize..)
            .and_then(|row| row.get(..usize::from(args.count)))
            .filter(|row| row.len() == child.param_count)
            .ok_or_else(|| invalid("private argument count"))?;
        self.ops([I::LocalGet(0), I::LocalGet(1)]);
        for (&id, &expected) in values.iter().zip(&child.slots) {
            let (ty, v) = self.scalar(id)?;
            if ty != expected {
                return Err(invalid("private argument type"));
            }
            self.op(I::LocalGet(v.id));
        }
        let origin =
            JitTrapOrigin::encode(JitBody::runtime_origin(self.bodies, site.target), site.pc)
                .ok_or_else(|| invalid("private call origin"))?;
        self.ops([
            I::Call(core),
            I::LocalSet(self.control),
            I::LocalSet(self.payload),
            I::LocalGet(self.control),
            I::I32WrapI64,
            I::I32Const(0),
            I::I32LtS,
        ]);
        self.open(I::If(BlockType::Empty))?;
        // Preserve the innermost failing body and rebase only the caller PC.
        self.ops([
            I::I64Const(origin as i64),
            I::LocalGet(self.payload),
            I::I64Const(!JitTrapOrigin::CALLER_MASK as i64),
            I::I64And,
            I::I64Const((origin & JitTrapOrigin::CALLER_MASK) as i64),
            I::I64Or,
            I::LocalGet(self.payload),
            I::I64Eqz,
            I::Select,
            I::LocalSet(self.payload),
            I::Br(self.depth - 1),
        ]);
        self.end();
        match site.result {
            JitSlot::Scalar(id) => {
                let (_, reg) = self.scalar(id)?;
                self.op(I::LocalGet(self.payload));
                if reg.bits < 64 {
                    self.op(I::I32WrapI64);
                }
                self.op(I::LocalSet(reg.id));
            }
            JitSlot::Empty => {}
            _ => return Err(Error::unsupported("private result requires scratch")),
        }
        Ok(())
    }
}
