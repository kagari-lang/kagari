//! Entries without transfers use reference SSA until return. Stateful
//! entries use physical homes and renew both bases across callbacks.
use super::Function;
use crate::{invalid, plan::Convention};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::check_cancel, diagnostic::BackendCompileError};
use kagari_exec::{
    jit::{CallArgs, Home, JitBanks, JitSlot},
    layout::transport::ScalarGroup,
};
use std::{fmt::Write, mem::offset_of};

impl Function<'_> {
    // A frame word cannot overwrite the invocation's bank descriptors.
    // The unannotated callbacks can replace both bases and all words.
    fn bank(&mut self, offset: usize) -> usize {
        let n = self.bank_uses;
        self.bank_uses += 1;
        writeln!(
            self.ir,
            "  %base{n} = getelementptr i8, ptr %runtime, i64 {offset}
  %bank{n} = load ptr, ptr %base{n}, !tbaa !15"
        )
        .unwrap();
        n
    }

    pub(super) fn root_home(&self, id: u32) -> Result<u32, BackendCompileError> {
        match self.body.ssa.homes.get(id as usize) {
            Some(&Home::Root(home)) if usize::from(home) < self.body.refs.len() => {
                Ok(u32::from(home))
            }
            _ => Err(invalid("expected a local root definition")),
        }
    }

    pub(super) fn load_roots(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let bank = self.bank(offset_of!(JitBanks, roots));
        for slot in 0..self.body.ref_count {
            check_cancel(cancel)?;
            let id = self.body.param_count + slot;
            writeln!(
                self.ir,
                "  %input{slot} = getelementptr ptr, ptr %bank{bank}, i64 {slot}
  %v{id} = load ptr, ptr %input{slot}, !tbaa !16"
            )
            .unwrap();
        }
        Ok(())
    }

    pub(super) fn copy_root(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let value = self.load_root(src)?;
        self.store_root(dst, &value);
        Ok(())
    }

    pub(super) fn load_root(&mut self, id: u32) -> Result<String, BackendCompileError> {
        if matches!(self.body.ssa.homes.get(id as usize), Some(Home::Local(_))) {
            return Ok(format!("%v{id}"));
        }
        let src = self.root_home(id)?;
        if self.convention == Convention::Entry {
            return Ok(format!("%v{id}"));
        }
        let n = self.bank(offset_of!(JitBanks, roots));
        writeln!(
            self.ir,
            "  %from{n} = getelementptr ptr, ptr %bank{n}, i64 {src}
  %root{n} = load ptr, ptr %from{n}, !tbaa !16"
        )
        .unwrap();
        Ok(format!("%root{n}"))
    }

    pub(super) fn define_root(&mut self, id: u32, value: &str) -> Result<(), BackendCompileError> {
        if self.convention == Convention::Entry
            || matches!(self.body.ssa.homes.get(id as usize), Some(Home::Local(_)))
        {
            writeln!(self.ir, "  %v{id} = getelementptr i8, ptr {value}, i64 0").unwrap();
        } else {
            self.store_root(self.root_home(id)?, value);
        }
        Ok(())
    }

    pub(super) fn store_root(&mut self, dst: u32, value: &str) {
        let n = self.bank(offset_of!(JitBanks, roots));
        writeln!(
            self.ir,
            "  %to{n} = getelementptr ptr, ptr %bank{n}, i64 {dst}
  store ptr {value}, ptr %to{n}, !tbaa !16"
        )
        .unwrap();
    }

    pub(super) fn window_effect(
        &mut self,
        pc: usize,
        args: CallArgs,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.stage_window(pc, args, cancel)?;
        self.effect(pc);
        Ok(())
    }

    /// This invocation already has a physical frame. Publish only local
    /// scalar reads, leaving partially staged arguments and roots in place.
    pub(super) fn local_effect(
        &mut self,
        pc: usize,
        inputs: &[JitSlot],
        output: JitSlot,
    ) -> Result<(), BackendCompileError> {
        if matches!(output, JitSlot::Group(..)) {
            return Err(invalid("unexpected grouped effect result"));
        }
        for (i, &slot) in inputs.iter().enumerate() {
            let words = match slot {
                JitSlot::Empty | JitSlot::Root(_) => continue,
                JitSlot::Scalar(id) => ScalarGroup::One([id]),
                JitSlot::Group(ids, None) => {
                    self.group_types(ids)?;
                    ids
                }
                JitSlot::Group(_, Some(_)) => return Err(invalid("unexpected mixed effect input")),
            };
            for (lane, &id) in words.as_slice().iter().enumerate() {
                let home = self.scalar_home(id)?;
                let value = self.pack(id, &format!("%input{pc}_{i}_{lane}"))?;
                let n = self.bank(offset_of!(JitBanks, scalars));
                writeln!(
                    self.ir,
                    "  %operand{n} = getelementptr i64, ptr %bank{n}, i64 {home}
  store i64 {value}, ptr %operand{n}, !tbaa !16"
                )
                .unwrap();
            }
        }
        self.effect(pc);
        if let JitSlot::Scalar(id) = output {
            let home = self.scalar_home(id)?;
            let n = self.bank(offset_of!(JitBanks, scalars));
            writeln!(
                self.ir,
                "  %reply{n} = getelementptr i64, ptr %bank{n}, i64 {home}
  %payload{pc} = load i64, ptr %reply{n}, !tbaa !16"
            )
            .unwrap();
            self.unpack_result(pc, output)?;
        }
        Ok(())
    }

    pub(super) fn stage_window(
        &mut self,
        pc: usize,
        args: CallArgs,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        // Earlier explicit staging survives until its consumer. Only
        // reconstruct the transfers deferred by the verified projection.
        for (i, &src) in args
            .deferred_roots(&self.body.ssa.operands)
            .iter()
            .enumerate()
        {
            check_cancel(cancel)?;
            self.copy_root(u32::from(args.ref_base) + i as u32, src)?;
        }
        let operands = self.arguments(args.scalars)?;
        if !operands.is_empty() {
            let n = self.bank(offset_of!(JitBanks, scalars));
            self.store_arguments(
                pc,
                operands,
                &format!("%bank{n}"),
                args.scalars.base,
                cancel,
            )?;
        }
        Ok(())
    }

    pub(super) fn store_arguments(
        &mut self,
        pc: usize,
        operands: &[u32],
        base: &str,
        first: u16,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for (index, &id) in operands.iter().enumerate() {
            check_cancel(cancel)?;
            let slot = usize::from(first) + index;
            let value = self.pack(id, &format!("%arg{pc}_{index}"))?;
            writeln!(
                self.ir,
                "  %slot{pc}_{index} = getelementptr i64, ptr {base}, i64 {slot}
  store i64 {value}, ptr %slot{pc}_{index}, !tbaa !16"
            )
            .unwrap();
        }
        Ok(())
    }
}
