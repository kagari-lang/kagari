//! LLVM pointer formation, alias metadata and local recovery edges.
use super::{Function, emit::Reg, width};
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
    jit::{CallArgs, JitBanks, JitBody, JitSlot, JitVmCtx, ScalarOperand},
};
use std::{fmt::Write, mem::offset_of, slice};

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
}

impl Memory for Function<'_> {
    type Miss = usize;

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

    fn address(&mut self, _: usize, base: Reg, start: i32, index: Reg, stride: usize) -> Reg {
        let ptr = self.pointer(base, start);
        // Avoid ABI rounding of integer allocation sizes at odd byte strides.
        let ty = if stride.is_power_of_two() {
            format!("i{}", stride * 8)
        } else {
            format!("[{stride} x i8]")
        };
        self.tmp(
            0,
            format_args!("getelementptr {ty}, ptr {ptr}, i64 {index}"),
        )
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
        let n = self.next_id();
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
        let n = self.next_id();
        writeln!(self.ir,"  br i1 {condition}, label %read{n}, label %skip{n}\nskip{n}:\n  br label %choose{n}\nread{n}:").unwrap();
        let raw = self.load(ptr, load);
        let word = self.resize(raw, 64, false);
        writeln!(self.ir, "  br label %choose{n}\nchoose{n}:").unwrap();
        self.tmp(
            64,
            format_args!("phi i64 [ {word}, %read{n} ], [ {other}, %skip{n} ]"),
        )
    }

    fn cold(&mut self) -> usize {
        self.next_id()
    }

    fn require(&mut self, condition: Reg, miss: usize) {
        let n = self.next_id();
        writeln!(
            self.ir,
            "  br i1 {condition}, label %accept{n}, label %miss{miss}\naccept{n}:"
        )
        .unwrap();
    }

    fn effect_at(
        &mut self,
        miss: Recovery<usize>,
        effect: Effect,
    ) -> Result<(), BackendCompileError> {
        match miss {
            Recovery::Always => self.local_effect(effect.pc, &effect.inputs, effect.output),
            Recovery::Retry(n) => {
                if !self.placement.physical || !self.recovering {
                    return Err(invalid("recoverable field needs a physical frame"));
                }
                // All guards precede the transfer. A successful store on the
                // fast edge skips Runtime entirely. Root results on both paths
                // are already committed to their common physical home.
                writeln!(
                    self.ir,
                    "  br label %hit_field{n}\nhit_field{n}:\n  br label %joined{n}\nmiss{n}:"
                )
                .unwrap();
                self.local_effect(effect.pc, &effect.inputs, JitSlot::Empty)?;
                let ids = match &effect.output {
                    JitSlot::Scalar(id) => slice::from_ref(id),
                    JitSlot::Group(ids, None) => ids.as_slice(),
                    JitSlot::Root(_) | JitSlot::Empty => &[],
                    JitSlot::Group(_, Some(_)) => return Err(invalid("mixed field result")),
                };
                for &id in ids {
                    let home = self.scalar_home(id)?;
                    let bank = self.bank(offset_of!(JitBanks, scalars));
                    writeln!(self.ir,"  %recovered{id} = getelementptr i64, ptr %bank{bank}, i64 {home}\n  %raw{id} = load i64, ptr %recovered{id}, !tbaa !16").unwrap();
                    let bits = width(self.carrier(id)?)?;
                    if bits != 64 {
                        writeln!(self.ir, "  %narrow{id} = trunc i64 %raw{id} to i{bits}").unwrap();
                    }
                }
                writeln!(self.ir, "  br label %joined{n}\njoined{n}:").unwrap();
                for &id in ids {
                    let bits = width(self.carrier(id)?)?;
                    let value = if bits == 64 { "raw" } else { "narrow" };
                    writeln!(self.ir,"  %v{id} = phi i{bits} [ %fast{id}, %hit_field{n} ], [ %{value}{id}, %resumeeffect{} ]",effect.pc).unwrap();
                }
                Ok(())
            }
            Recovery::Inactive(n) => {
                writeln!(self.ir, "  br label %after{n}\nmiss{n}:").unwrap();
                self.local_effect(effect.pc, &effect.inputs, JitSlot::Empty)?;
                writeln!(self.ir, "  ret i32 {JIT_STATUS_INVALID_RUNTIME}\nafter{n}:").unwrap();
                Ok(())
            }
        }
    }
}
