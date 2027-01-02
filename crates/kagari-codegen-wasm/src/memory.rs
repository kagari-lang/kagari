//! Shared lowering uses unsigned word carriers for object addresses.
//! Narrow only at a verified memory operation, after the full index check.
use crate::{
    abi::{self, mem},
    function::{Lower, Reg},
    invalid,
};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::physical::{
        Emit,
        memory::{Area, Effect, Load, Memory, Receiver, Recovery},
    },
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::{
    abi::wasm::{EFFECT, REMEMBER},
    jit::{CallArgs, JitBody},
    layout::TargetLayout,
};
use wasm_encoder::{BlockType, Instruction as I, MemArg};

fn operand(offset: i32, area: Area, bits: u32) -> MemArg {
    let align = if matches!(area, Area::Unaligned) {
        0
    } else {
        (bits / 8).ilog2()
    };
    MemArg {
        align,
        ..mem(offset as u64)
    }
}

impl Lower<'_> {
    fn pointer(&mut self, ptr: Reg) {
        self.op(I::LocalGet(ptr.id));
        if ptr.bits == 64 {
            self.op(I::I32WrapI64);
        }
    }

    fn root_at(&mut self, offset: u64) -> Reg {
        self.base(abi::ROOTS);
        self.ops([I::I32Load(mem(offset)), I::I64ExtendI32U]);
        self.save(64)
    }
}

impl Memory for Lower<'_> {
    type Miss = u32;

    fn body(&self) -> &JitBody {
        self.body
    }

    fn target(&self) -> TargetLayout {
        TargetLayout::WASM32
    }

    fn direct_heap(&self) -> bool {
        self.target().direct_heap()
    }

    fn direct_window(&self) -> bool {
        false
    }

    fn consume(&mut self, _: usize, args: CallArgs, _: &CancellationToken) -> Result<(), Error> {
        self.stage(args)
    }

    fn retire(&mut self) -> Result<(), Error> {
        Err(Error::unsupported("direct call window retirement"))
    }

    fn root(&mut self, id: u32) -> Result<Reg, Error> {
        Ok(self.root_at(self.root_slot(id)?))
    }

    fn set_root(&mut self, id: u32, word: Reg) -> Result<(), Error> {
        let offset = self.root_slot(id)?;
        self.base(abi::ROOTS);
        self.pointer(word);
        self.op(I::I32Store(mem(offset)));
        Ok(())
    }

    fn root_arg(&mut self, args: CallArgs, index: u16) -> Result<Reg, Error> {
        if let Some(&id) = args
            .deferred_roots(&self.body.ssa.operands)
            .get(usize::from(index))
        {
            return self.root(id);
        }
        if index >= args.roots {
            return Err(invalid("missing root argument"));
        }
        Ok(self.root_at(
            (u64::from(args.ref_base) + u64::from(index))
                * u64::from(self.target().pointer_bytes()),
        ))
    }

    fn bound_length(&mut self, _: Receiver) -> Result<Option<Reg>, Error> {
        Ok(None)
    }

    fn address(&mut self, _: usize, base: Reg, start: i32, index: Reg, stride: usize) -> Reg {
        self.pointer(base);
        self.ops([I::I32Const(start), I::I32Add]);
        self.pointer(index);
        self.ops([
            I::I32Const(stride as i32),
            I::I32Mul,
            I::I32Add,
            I::I64ExtendI32U,
        ]);
        self.save(64)
    }

    fn load(&mut self, ptr: Reg, load: Load) -> Reg {
        self.pointer(ptr);
        let arg = operand(load.offset, load.area, load.bits);
        self.op(match load.bits {
            8 => I::I32Load8U(arg),
            16 => I::I32Load16U(arg),
            32 => I::I32Load(arg),
            64 => I::I64Load(arg),
            _ => unreachable!("verified physical width"),
        });
        self.save(load.bits)
    }

    fn store(&mut self, ptr: Reg, offset: i32, area: Area, value: Reg) {
        self.pointer(ptr);
        self.op(I::LocalGet(value.id));
        let arg = operand(offset, area, value.bits);
        self.op(match value.bits {
            8 => I::I32Store8(arg),
            16 => I::I32Store16(arg),
            32 => I::I32Store(arg),
            64 => I::I64Store(arg),
            _ => unreachable!("verified physical width"),
        });
    }

    fn when(&mut self, condition: Reg, _: bool, emit: impl FnOnce(&mut Self)) {
        self.ops([I::LocalGet(condition.id), I::If(BlockType::Empty)]);
        emit(self);
        self.op(I::End);
    }

    fn remember(&mut self, parent: Reg) {
        self.op(I::LocalGet(0));
        self.pointer(parent);
        self.ops([I::I32Const(REMEMBER as i32), I::Call(abi::LEAVES), I::Drop]);
    }

    fn load_or(&mut self, condition: Reg, ptr: Reg, load: Load, other: Reg) -> Reg {
        self.ops([I::LocalGet(condition.id), I::If(BlockType::Empty)]);
        let raw = self.load(ptr, load);
        let result = self.resize(raw, 64, false);
        self.ops([
            I::Else,
            I::LocalGet(other.id),
            I::LocalSet(result.id),
            I::End,
        ]);
        result
    }

    fn cold(&mut self) -> u32 {
        self.ops([I::Block(BlockType::Empty), I::Block(BlockType::Empty)]);
        self.depth += 2;
        self.depth
    }

    fn require(&mut self, condition: Reg, miss: u32) {
        self.ops([
            I::LocalGet(condition.id),
            I::I32Eqz,
            I::BrIf(self.depth - miss),
        ]);
    }

    fn effect_at(&mut self, miss: Recovery<u32>, effect: Effect) -> Result<(), Error> {
        if let Recovery::Retry(label) | Recovery::Inactive(label) = miss {
            if self.depth != label {
                return Err(invalid("unbalanced access guard"));
            }
            self.op(I::Br(1));
            self.end();
            self.transfer(effect.pc, EFFECT, effect.output)?;
            self.end();
            return Ok(());
        }
        self.transfer(effect.pc, EFFECT, effect.output)
    }
}
