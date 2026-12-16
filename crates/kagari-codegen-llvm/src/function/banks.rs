//! Keep all managed values in the physical frame's initialized shadow
//! slots. A callback can replace both banks, including on ordinary success.
use super::Function;
use crate::invalid;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::check_cancel, diagnostic::BackendCompileError};
use kagari_exec::jit::{CallArgs, Home, JitBanks};
use std::{fmt::Write, mem::offset_of};

impl Function<'_> {
    // Name each use independently. LLVM can merge loads until the next
    // transfer, without making a bank pointer live across it.
    fn bank(&mut self, offset: usize) -> usize {
        let n = self.bank_uses;
        self.bank_uses += 1;
        writeln!(
            self.ir,
            "  %base{n} = getelementptr i8, ptr %runtime, i64 {offset}
  %bank{n} = load ptr, ptr %base{n}"
        )
        .unwrap();
        n
    }

    pub(super) fn root_home(&self, id: u32) -> Result<u32, BackendCompileError> {
        match self.body.ssa.homes.get(id as usize) {
            Some(&Home::Root(home)) => Ok(u32::from(home)),
            _ => Err(invalid("expected a local root definition")),
        }
    }

    pub(super) fn copy_root(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let src = self.root_home(src)?;
        let n = self.bank(offset_of!(JitBanks, roots));
        writeln!(
            self.ir,
            "  %from{n} = getelementptr ptr, ptr %bank{n}, i64 {src}
  %root{n} = load ptr, ptr %from{n}
  %to{n} = getelementptr ptr, ptr %bank{n}, i64 {dst}
  store ptr %root{n}, ptr %to{n}"
        )
        .unwrap();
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
  store i64 {value}, ptr %slot{pc}_{index}"
            )
            .unwrap();
        }
        Ok(())
    }
}
