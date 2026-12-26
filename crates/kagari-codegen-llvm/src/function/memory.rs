//! LLVM pointer formation, alias metadata and local recovery edges.
use super::{Function, emit::Reg};
use crate::invalid;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::physical::{
        Emit,
        memory::{Area, Effect, Load, Memory, Receiver, Recovery},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::native_call::JIT_STATUS_INVALID_RUNTIME,
    jit::{CallArgs, JitBody, JitSlot, JitVmCtx, ScalarOperand},
};
use std::{fmt::Write, mem::offset_of};

fn metadata(area: Area) -> &'static str {
    match area {
        Area::Header => "!tbaa !11",
        Area::Field => "!tbaa !12",
        Area::Roots => "!tbaa !13",
        Area::Elements => "!tbaa !14",
        Area::Unaligned => "align 1, !tbaa !14",
    }
}

impl Function<'_> {
    fn pointer(&mut self, base: Reg, offset: i32) -> Reg {
        let ptr = if base.bits == 0 {
            base
        } else {
            self.tmp(0, format_args!("inttoptr i64 {base} to ptr"))
        };
        if offset == 0 {
            return ptr;
        }
        self.tmp(0, format_args!("getelementptr i8, ptr {ptr}, i64 {offset}"))
    }

    fn label(&mut self) -> u32 {
        let n = self.fresh;
        self.fresh += 1;
        n
    }
}

impl Memory for Function<'_> {
    type Miss = u32;

    fn body(&self) -> &JitBody {
        self.body
    }

    fn direct_heap(&self) -> bool {
        true
    }

    fn direct_window(&self) -> bool {
        !self.placement.physical || self.body.outgoing_refs == 0
    }

    fn consume(
        &mut self,
        pc: usize,
        args: CallArgs,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.window_effect(pc, args, cancel)
    }

    fn retire(&mut self) -> Result<(), BackendCompileError> {
        debug_assert!(self.direct_window());
        Ok(())
    }

    fn root(&mut self, id: u32) -> Result<Reg, BackendCompileError> {
        let ptr = self.load_root(id)?;
        Ok(self.tmp(64, format_args!("ptrtoint ptr {ptr} to i64")))
    }

    fn set_root(&mut self, id: u32, word: Reg) -> Result<(), BackendCompileError> {
        let ptr = self.pointer(word, 0);
        self.define_root(id, &ptr.to_string())
    }

    fn root_arg(&mut self, args: CallArgs, index: u16) -> Result<Reg, BackendCompileError> {
        let id = args
            .deferred_roots(&self.body.ssa.operands)
            .get(usize::from(index))
            .ok_or_else(|| invalid("missing reference SSA argument"))?;
        self.root(*id)
    }

    fn bound_length(&mut self, owner: Receiver) -> Result<Option<Reg>, BackendCompileError> {
        let Receiver::Local(id) = owner else {
            return Ok(None);
        };
        Ok(match self.lengths.get(&id).copied() {
            Some(ScalarOperand::Immediate(n)) => Some(self.int(64, i64::from(n))),
            Some(ScalarOperand::Slot(id)) => {
                let (_, v) = self.scalar(id)?;
                Some(self.resize(v, 64, false))
            }
            None => None,
        })
    }

    fn address(&mut self, pc: usize, base: Reg, start: i32, index: Reg, stride: usize) -> Reg {
        let ptr = self.pointer(base, start);
        let address = Reg::address(pc);
        // Avoid ABI rounding of integer allocation sizes at odd byte strides.
        let ty = if stride.is_power_of_two() {
            format!("i{}", stride * 8)
        } else {
            format!("[{stride} x i8]")
        };
        writeln!(
            self.ir,
            "  {address} = getelementptr {ty}, ptr {ptr}, i64 {index}"
        )
        .unwrap();
        address
    }

    fn load(&mut self, ptr: Reg, load: Load) -> Reg {
        let ptr = self.pointer(ptr, load.offset);
        let n = load.bits;
        self.tmp(
            n,
            format_args!("load i{n}, ptr {ptr}, {}", metadata(load.area)),
        )
    }

    fn store(&mut self, ptr: Reg, offset: i32, area: Area, value: Reg) {
        let ptr = self.pointer(ptr, offset);
        writeln!(
            self.ir,
            "  store i{} {value}, ptr {ptr}, {}",
            value.bits,
            metadata(area)
        )
        .unwrap();
    }

    fn when(&mut self, condition: Reg, _: bool, emit: impl FnOnce(&mut Self)) {
        let n = self.label();
        writeln!(
            self.ir,
            "  br i1 {condition}, label %write{n}, label %done_write{n}\nwrite{n}:"
        )
        .unwrap();
        emit(self);
        writeln!(self.ir, "  br label %done_write{n}\ndone_write{n}:").unwrap();
    }

    fn remember(&mut self, parent: Reg) {
        let offset = offset_of!(JitVmCtx, remember);
        let slot = self.tmp(0, format_args!("getelementptr i8, ptr %ctx, i64 {offset}"));
        let callback = self.tmp(0, format_args!("load ptr, ptr {slot}"));
        let ptr = self.pointer(parent, 0);
        writeln!(self.ir, "  call void {callback}(ptr %runtime, ptr {ptr})").unwrap();
    }

    fn load_or(&mut self, condition: Reg, ptr: Reg, load: Load, other: Reg) -> Reg {
        let n = self.label();
        writeln!(self.ir,"  br i1 {condition}, label %read{n}, label %skip{n}\nskip{n}:\n  br label %choose{n}\nread{n}:").unwrap();
        let raw = self.load(ptr, load);
        let word = self.resize(raw, 64, false);
        writeln!(self.ir, "  br label %choose{n}\nchoose{n}:").unwrap();
        self.tmp(
            64,
            format_args!("phi i64 [ {word}, %read{n} ], [ {other}, %skip{n} ]"),
        )
    }

    fn cold(&mut self) -> u32 {
        self.label()
    }

    fn require(&mut self, condition: Reg, miss: u32) {
        let n = self.label();
        writeln!(
            self.ir,
            "  br i1 {condition}, label %accept{n}, label %miss{miss}\naccept{n}:"
        )
        .unwrap();
    }

    fn effect_at(
        &mut self,
        miss: Recovery<u32>,
        effect: Effect,
    ) -> Result<(), BackendCompileError> {
        match miss {
            Recovery::Always => self.local_effect(effect.pc, &effect.inputs, effect.output),
            Recovery::Retry(_) => Err(BackendCompileError::unsupported("LLVM recoverable access")),
            Recovery::Inactive(n) => {
                writeln!(self.ir, "  br label %after{n}\nmiss{n}:").unwrap();
                self.local_effect(effect.pc, &effect.inputs, JitSlot::Empty)?;
                writeln!(self.ir, "  ret i32 {JIT_STATUS_INVALID_RUNTIME}\nafter{n}:").unwrap();
                Ok(())
            }
        }
    }
}
