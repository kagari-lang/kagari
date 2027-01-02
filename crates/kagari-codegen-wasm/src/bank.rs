//! Unexpanded fixed frames keep Compact home numbers. A root lives in
//! the Reference Bank throughout its lifetime, never in a Wasm local
//! across a transfer. Only scalar definitions have a cached local.
use crate::{
    abi::{self, mem, word},
    function::Lower,
    invalid,
};
use kagari_codegen::{
    compact::{
        graph::{Poll, origin, values::snapshot},
        physical::{Emit, access},
    },
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::{
    abi::wasm::{CALL, EFFECT, RESTART},
    jit::{CallArgs, Home, JitInstruction as Op, JitSlot},
    layout::TargetLayout,
};
use wasm_encoder::{BlockType, Instruction as I};

const ROOT: u64 = TargetLayout::WASM32.pointer_bytes() as u64;

impl Lower<'_> {
    pub fn base(&mut self, field: u64) {
        self.ops([I::LocalGet(0), I::I32Load(mem(field))]);
    }

    pub fn root_slot(&self, id: u32) -> Result<u64, Error> {
        match self.body.ssa.homes[id as usize] {
            Home::Root(slot) => Ok(u64::from(slot) * ROOT),
            _ => Err(Error::unsupported("nonlocal root")),
        }
    }

    pub fn root_edge(&self, src: u32, dst: u32) -> Result<(), Error> {
        let home = |id: u32| self.body.ssa.homes[id as usize];
        if home(src) == home(dst) || matches!(home(dst), Home::RootWindow(_)) {
            Ok(())
        } else {
            Err(Error::unsupported("remapped root edge"))
        }
    }

    fn scalar_offset(&self, id: u32) -> Result<u64, Error> {
        match self.body.ssa.homes[id as usize] {
            Home::Scalar(slot) => Ok(u64::from(slot) * 8),
            _ => Err(Error::unsupported("nonlocal scalar")),
        }
    }

    pub fn mirror(&mut self, id: u32) -> Result<(), Error> {
        if self.banked {
            let offset = self.scalar_offset(id)?;
            self.base(abi::SCALARS);
            self.pack(id)?;
            self.op(I::I64Store(word(offset)));
        }
        Ok(())
    }

    pub fn copy_root(&mut self, dst: u64, src: u32) -> Result<(), Error> {
        let offset = self.root_slot(src)?;
        self.base(abi::ROOTS);
        self.base(abi::ROOTS);
        self.ops([I::I32Load(mem(offset)), I::I32Store(mem(dst))]);
        Ok(())
    }

    pub fn stage(&mut self, args: CallArgs) -> Result<(), Error> {
        let s = args.scalars;
        let first = s.first as usize;
        for (i, &id) in self.body.ssa.operands[first..first + usize::from(s.count)]
            .iter()
            .enumerate()
        {
            self.check_budget()?;
            self.base(abi::SCALARS);
            self.pack(id)?;
            self.op(I::I64Store(word((u64::from(s.base) + i as u64) * 8)));
        }
        for (i, &id) in args
            .deferred_roots(&self.body.ssa.operands)
            .iter()
            .enumerate()
        {
            self.check_budget()?;
            self.copy_root((u64::from(args.ref_base) + i as u64) * ROOT, id)?;
        }
        Ok(())
    }

    pub fn transfer(&mut self, pc: usize, kind: u32, result: JitSlot) -> Result<(), Error> {
        self.ops([
            I::LocalGet(0),
            I::I32Const(pc as i32),
            I::I32Const(kind as i32),
            I::Call(abi::LEAVES),
        ]);
        let status = self.save(32);
        self.op(I::LocalGet(status.id));
        self.open(I::If(BlockType::Empty))?;
        self.ops([
            I::I64Const(0),
            I::LocalSet(self.payload),
            I::LocalGet(status.id),
            I::I64ExtendI32U,
            I::I64Const(32),
            I::I64Shl,
            I::I64Const(1 << 31),
            I::I64Or,
            I::LocalSet(self.control),
            I::Br(self.depth - 1),
        ]);
        self.end();
        match result {
            JitSlot::Scalar(id) => {
                let (_, v) = self.scalar(id)?;
                if kind == CALL {
                    self.ops([I::LocalGet(0), I::I64Load(word(abi::REPLY))]);
                } else {
                    let offset = self.scalar_offset(id)?;
                    self.base(abi::SCALARS);
                    self.op(I::I64Load(word(offset)));
                }
                if v.bits < 64 {
                    self.op(I::I32WrapI64);
                }
                self.op(I::LocalSet(v.id));
                if kind == CALL {
                    self.mirror(id)?;
                }
            }
            JitSlot::Group(..) => return Err(Error::unsupported("grouped Runtime reply")),
            _ => {}
        }
        Ok(())
    }

    pub fn banked_op(&mut self, op: &Op) -> Result<(), Error> {
        match *op {
            Op::CopyRoot { dst, src } => return self.copy_root(self.root_slot(dst)?, src),
            Op::StageRoot { dst, src } => return self.copy_root(u64::from(dst) * ROOT, src),
            Op::BindArrayLength { .. } => return Ok(()),
            _ => {}
        }
        let (kind, result) = match *op {
            Op::Direct(ref site) => (CALL, site.result),
            Op::Call(site) if site.self_tail => {
                self.stage(site.args)?;
                self.poll(Poll::before(op))?;
                self.ops([
                    I::LocalGet(0),
                    I::I32Const(site.pc as i32),
                    I::I32Const(RESTART as i32),
                    I::Call(abi::LEAVES),
                ]);
                self.open(I::If(BlockType::Empty))?;
                // Runtime committed the entire outgoing snapshot to the
                // parameter prefix. Reload it before redoing the entry join.
                for i in 0..self.body.param_count {
                    let (_, v) = self.scalar(i as u32)?;
                    self.base(abi::SCALARS);
                    self.op(I::I64Load(word(i as u64 * 8)));
                    if v.bits < 64 {
                        self.op(I::I32WrapI64);
                    }
                    self.op(I::LocalSet(v.id));
                }
                self.op(I::Br(self.depth - 2));
                self.end();
                return self.transfer(site.pc as usize, CALL, site.result);
            }
            Op::Call(site) => (CALL, site.result),
            Op::Dispatch(ref group) => (CALL, group.call.result),
            Op::Effect { output, .. } => (EFFECT, output),
            Op::Field {
                pc,
                receiver,
                layout,
                transfer,
            } => return access::field(self, pc, receiver, layout, transfer),
            Op::Array {
                pc,
                receiver,
                index,
                storage,
                transfer,
            } => return access::array(self, pc, receiver, index, storage, transfer),
            Op::ProductArray {
                pc,
                receiver,
                index,
                ref layout,
                ref transfer,
            } => return access::product(self, pc, receiver, index, layout, transfer),
            Op::Construct(_)
            | Op::ArrayRepeat { .. }
            | Op::Literal { .. }
            | Op::StaticRoot { .. } => (EFFECT, JitSlot::Empty),
            Op::Enum { dst, .. } if self.body.value_type(dst).is_some() => {
                (EFFECT, JitSlot::Scalar(dst))
            }
            Op::Enum { .. } => (EFFECT, JitSlot::Empty),
            _ => return Err(Error::unsupported("unsupported fixed-frame operation")),
        };
        if let Some(args) = snapshot(op) {
            self.stage(args)?;
        }
        self.transfer(
            origin(op).ok_or_else(|| invalid("missing transfer PC"))?,
            kind,
            result,
        )
    }
}
