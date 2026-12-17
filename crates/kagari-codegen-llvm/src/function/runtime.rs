//! Synchronous call handoff to the current physical Runtime frame.
use super::{Function, width};
use crate::invalid;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::check_cancel, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
    jit::{CallArgs, CallSite, CallTarget, JIT_STATUS_TAIL, JitSlot, JitVmCtx, PollSite},
};
use std::{fmt::Write, mem::offset_of};

#[derive(Default)]
pub(super) struct Frame<'a> {
    reply: usize,
    snapshot: usize,
    restarts: Vec<(usize, &'a [u32])>,
}

impl Frame<'_> {
    pub(super) fn reserve_reply(&mut self, result: JitSlot) {
        self.reply = self.reply.max(match result {
            JitSlot::Group(words, _) => words.width(),
            _ => 1,
        });
    }

    pub(super) fn has_reply(&self) -> bool {
        self.reply != 0
    }

    pub(super) fn has_restarts(&self) -> bool {
        !self.restarts.is_empty()
    }

    // One disjoint output and one snapshot per frame, reused after each
    // synchronous return. Only the evaluated arguments need stack homes.
    pub(super) fn allocate(&self, ir: &mut String) {
        if self.has_reply() {
            writeln!(
                ir,
                "  %reply = alloca i64, i64 {}, align 8
  %snapshot = getelementptr i64, ptr %reply, i64 {}",
                self.reply + self.snapshot,
                self.reply
            )
            .unwrap();
        }
    }
}

impl Function<'_> {
    /// A confirmed restart changes the active parameters in parallel.
    /// The callback only borrows a snapshot. Keep the SSA inputs live.
    pub(super) fn restart_parameters(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.ir
            .push_str("  br label %entry\nentry:\n  %resumed = phi i1 [ false, %prologue ]");
        for &(pc, _) in &self.frame.restarts {
            check_cancel(cancel)?;
            write!(self.ir, ", [ true, %restart{pc} ]").unwrap();
        }
        self.ir.push('\n');
        for id in 0..self.body.param_count {
            let bits = width(self.carrier(id as u32)?)?;
            write!(
                self.ir,
                "  %v{id} = phi i{bits} [ %initial{id}, %prologue ]"
            )
            .unwrap();
            for &(pc, values) in &self.frame.restarts {
                check_cancel(cancel)?;
                write!(self.ir, ", [ %v{}, %restart{pc} ]", values[id]).unwrap();
            }
            self.ir.push('\n');
        }
        Ok(())
    }

    fn scalar_snapshot(
        &mut self,
        pc: usize,
        args: CallArgs,
        self_tail: bool,
        cancel: &CancellationToken,
    ) -> Result<&'static str, BackendCompileError> {
        let operands = self.arguments(args.scalars)?;
        if self_tail && operands.len() != self.body.param_count {
            return Err(invalid("invalid self-tail snapshot"));
        }
        self.frame.snapshot = self.frame.snapshot.max(operands.len());
        if self_tail {
            self.frame.restarts.push((pc, operands));
            // The first approval also marks the active frame in traces.
            // Later restarts retain the call poll without re-admission.
            if EXECUTION_CANCELLATION {
                writeln!(
                    self.ir,
                    "  br i1 %resumed, label %repeat{pc}, label %select{pc}\nrepeat{pc}:"
                )
                .unwrap();
                self.poll(format_args!("tail{pc}"), PollSite::Instruction(pc));
                writeln!(self.ir, "  br label %restart{pc}").unwrap();
            } else {
                writeln!(
                    self.ir,
                    "  br i1 %resumed, label %restart{pc}, label %select{pc}"
                )
                .unwrap();
            }
            writeln!(self.ir, "select{pc}:").unwrap();
        }
        self.store_arguments(pc, operands, "%snapshot", 0, cancel)?;
        // A non-null empty snapshot still selects the scalar protocol.
        Ok("%snapshot")
    }

    pub(super) fn callback(
        &mut self,
        site: CallSite,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        // Runtime can materialize a grouped result for a managed caller.
        // A caller asking for components requires the exact group instead.
        if matches!(site.result, JitSlot::Group(..)) {
            let child = match site.target {
                CallTarget::Current(index) | CallTarget::Helper(index) => {
                    self.bodies.get(index as usize).and_then(Option::as_ref)
                }
                _ => None,
            };
            self.check_result(site.result, child)?;
        }
        self.runtime_call(
            site.pc as usize,
            site.args,
            site.result,
            site.self_tail,
            cancel,
        )
    }

    pub(super) fn runtime_call(
        &mut self,
        pc: usize,
        args: CallArgs,
        result: JitSlot,
        self_tail: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.frame.reserve_reply(result);
        let input = if self.body.banked() {
            self.stage_window(pc, args, cancel)?;
            "null"
        } else {
            self.scalar_snapshot(pc, args, self_tail, cancel)?
        };
        let offset = offset_of!(JitVmCtx, call);
        writeln!(
            self.ir,
            "  %hook{pc} = getelementptr i8, ptr %ctx, i64 {offset}
  %invoke{pc} = load ptr, ptr %hook{pc}
  %control{pc} = notail call i32 %invoke{pc}(ptr %runtime, i64 {pc}, ptr {input}, ptr %reply)"
        )
        .unwrap();
        if self_tail {
            writeln!(
                self.ir,
                "  %tail{pc} = icmp eq i32 %control{pc}, {JIT_STATUS_TAIL}
  br i1 %tail{pc}, label %restart{pc}, label %ordinary{pc}
restart{pc}:
  br label %entry
ordinary{pc}:"
            )
            .unwrap();
        }
        writeln!(
            self.ir,
            "  %done{pc} = icmp eq i32 %control{pc}, {JIT_STATUS_OK}
  br i1 %done{pc}, label %continue{pc}, label %error{pc}
error{pc}:
  ret i32 %control{pc}
continue{pc}:"
        )
        .unwrap();
        if let JitSlot::Scalar(_) = result {
            writeln!(self.ir, "  %payload{pc} = load i64, ptr %reply").unwrap();
        }
        self.unpack_result(pc, result)
    }
}
