//! Keep the pointer-based Compact ABI at the exported boundary. The
//! internal return carries scalar bits and the return PC, or a trap
//! origin and a negative status. Scalar groups use a caller-owned area
//! on both routes. Only the public entry appends a completion word.
use super::{Function, width};
use crate::{core_symbol, invalid, plan::Convention};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::check_cancel, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::{
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
        representation::ValueType,
    },
    jit::{DirectCall, JitBody, JitSlot, JitTrapOrigin, JitVmCtx, ScalarSnapshot},
    layout::transport::ScalarGroup,
    native_bundle::symbol,
};
use std::{
    fmt::{Display, Write},
    mem::offset_of,
};

impl<'a> Function<'a> {
    pub(super) fn arguments(&self, args: ScalarSnapshot) -> Result<&'a [u32], BackendCompileError> {
        let first = args.first as usize;
        self.body
            .ssa
            .operands
            .get(first..first + usize::from(args.count))
            .ok_or_else(|| invalid("missing scalar call operands"))
    }

    pub(super) fn pack(&mut self, id: u32, name: &str) -> Result<String, BackendCompileError> {
        let ty = self.carrier(id)?;
        let bits = width(ty)?;
        if bits == 64 {
            return Ok(format!("%v{id}"));
        }
        let extend = if ty == ValueType::I32 { "sext" } else { "zext" };
        writeln!(self.ir, "  {name} = {extend} i{bits} %v{id} to i64").unwrap();
        Ok(name.to_owned())
    }

    pub(super) fn begin_core(
        &mut self,
        index: u32,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        write!(
            self.ir,
            "\ndefine internal fastcc {{i64, i32}} @{}(ptr %ctx",
            core_symbol(index as usize)
        )
        .unwrap();
        self.parameters(cancel)?;
        self.ir.push_str(") nounwind uwtable {\nentry:\n");
        Ok(())
    }

    fn parameters(&mut self, cancel: &CancellationToken) -> Result<(), BackendCompileError> {
        if self.body.group_result.is_some() {
            self.ir.push_str(", ptr %out");
        }
        for id in 0..self.body.param_count {
            check_cancel(cancel)?;
            let bits = width(self.carrier(id as u32)?)?;
            write!(self.ir, ", i{bits} %v{id}").unwrap();
        }
        Ok(())
    }

    pub(super) fn begin_entry(
        &mut self,
        index: u32,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        writeln!(
            self.ir,
            "\ndefine i32 @{}(ptr %ctx, ptr %incoming, ptr %out) nounwind uwtable {{",
            symbol(index)
        )
        .unwrap();
        let restarts = self.frame.has_restarts();
        let label = if restarts { "prologue" } else { "entry" };
        writeln!(self.ir, "{label}:").unwrap();
        if EXECUTION_CANCELLATION && (restarts || self.body.has_loop()) {
            let offset = offset_of!(JitVmCtx, cancel_flag);
            writeln!(self.ir, "  %signal_addr = getelementptr i8, ptr %ctx, i64 {offset}\n  %cancel_flag = load ptr, ptr %signal_addr").unwrap();
        }
        if self.convention == Convention::Unbound || self.body.banked() {
            // The invocation outlives every callback. Only its borrowed
            // bank projections change across a collecting transfer.
            self.ir.push_str("  %runtime = load ptr, ptr %ctx\n");
            self.frame.allocate(self.ir);
        }
        if self.convention == Convention::Entry && self.body.banked() {
            self.load_roots(cancel)?;
        }
        if restarts {
            self.load_parameters("initial", cancel)?;
            self.restart_parameters(cancel)
        } else {
            self.load_parameters("v", cancel)
        }
    }

    fn load_parameters(
        &mut self,
        prefix: &str,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for id in 0..self.body.param_count {
            check_cancel(cancel)?;
            let ty = self.carrier(id as u32)?;
            if ty == ValueType::Unit {
                writeln!(self.ir, "  %{prefix}{id} = add i1 0, 0").unwrap();
                continue;
            }
            let bits = width(ty)?;
            let name = if bits == 64 { prefix } else { "bits" };
            writeln!(
                self.ir,
                "  %arg{id} = getelementptr i64, ptr %incoming, i64 {id}
  %{name}{id} = load i64, ptr %arg{id}"
            )
            .unwrap();
            if bits != 64 {
                writeln!(self.ir, "  %{prefix}{id} = trunc i64 %bits{id} to i{bits}").unwrap();
            }
        }
        Ok(())
    }

    pub(super) fn adapter(
        &mut self,
        index: u32,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.begin_entry(index, cancel)?;
        write!(
            self.ir,
            "  %pair = notail call fastcc {{i64, i32}} @{}(ptr %ctx",
            core_symbol(index as usize)
        )
        .unwrap();
        self.parameters(cancel)?;
        let origin = offset_of!(JitVmCtx, trap_origin);
        writeln!(
            self.ir,
            ")\n  %value = extractvalue {{i64, i32}} %pair, 0
  %status = extractvalue {{i64, i32}} %pair, 1
  %ok = icmp sge i32 %status, 0
  br i1 %ok, label %success, label %failure
failure:
  %origin = getelementptr i8, ptr %ctx, i64 {origin}
  store i64 %value, ptr %origin
  ret i32 %status
success:
  %control = zext i32 %status to i64"
        )
        .unwrap();
        if self.scalar_result {
            self.ir.push_str("  store i64 %value, ptr %out\n");
        }
        self.publish("", "%control");
        self.ir.push_str("}\n");
        Ok(())
    }

    // Entry callers check width and root presence as well as the return PC.
    // This word is outside the private result area and its snapshot.
    fn publish(&mut self, label: impl Display, pc: impl Display) {
        if let Some(group) = self.body.group_result {
            let count = group.words.width();
            let marker = group.marker();
            writeln!(
                self.ir,
                "  %complete{label} = getelementptr i64, ptr %out, i64 {count}
  store i64 {marker}, ptr %complete{label}"
            )
            .unwrap();
        }
        let offset = offset_of!(JitVmCtx, return_pc);
        writeln!(
            self.ir,
            "  %pc{label} = getelementptr i8, ptr %ctx, i64 {offset}
  store i64 {pc}, ptr %pc{label}
  ret i32 {JIT_STATUS_OK}"
        )
        .unwrap();
    }

    /// Physical homes are consecutive even when the SSA definitions are not.
    pub(super) fn group_types(
        &self,
        ids: ScalarGroup<u32>,
    ) -> Result<&[ValueType], BackendCompileError> {
        let first = usize::from(self.scalar_home(ids.as_slice()[0])?);
        for (index, &id) in ids.as_slice().iter().enumerate().skip(1) {
            if usize::from(self.scalar_home(id)?) != first + index {
                return Err(invalid("noncontiguous scalar group"));
            }
        }
        self.body
            .slots
            .get(first..first + ids.width())
            .ok_or_else(|| invalid("missing scalar group slots"))
    }

    /// A callback may lack a projected callee. Its checked local destination
    /// still determines the requested reply area.
    pub(super) fn check_result(
        &self,
        value: JitSlot,
        owner: Option<&JitBody>,
    ) -> Result<(), BackendCompileError> {
        let actual = match value {
            JitSlot::Group(ids, root) => {
                if let Some(id) = root {
                    self.root_home(id)?;
                    if self.convention == Convention::Core {
                        return Err(invalid("private scalar body requires a root bank"));
                    }
                }
                Some((self.group_types(ids)?, root.is_some()))
            }
            _ => None,
        };
        if let Some(body) = owner
            && body
                .group_result
                .as_ref()
                .map(|group| (group.words.as_slice(), group.root))
                != actual
        {
            return Err(invalid("inconsistent scalar group result"));
        }
        Ok(())
    }

    pub(super) fn return_value(
        &mut self,
        n: usize,
        pc: usize,
        value: JitSlot,
    ) -> Result<(), BackendCompileError> {
        self.check_result(value, Some(self.body))?;
        // Only an entry without callbacks holds roots in SSA. Publish the
        // verified home before completing the scalar part of the same result.
        if self.convention == Convention::Entry
            && let JitSlot::Root(id) | JitSlot::Group(_, Some(id)) = value
        {
            self.store_root(self.root_home(id)?, &format!("%v{id}"));
        }
        let value = match value {
            JitSlot::Empty | JitSlot::Root(_) => "0".to_owned(),
            JitSlot::Scalar(id) => {
                self.scalar_result = true;
                self.pack(id, &format!("%result{n}"))?
            }
            JitSlot::Group(ids, _) => {
                for (index, &id) in ids.as_slice().iter().enumerate() {
                    let bits = self.pack(id, &format!("%result{n}_{index}"))?;
                    writeln!(
                        self.ir,
                        "  %out{n}_{index} = getelementptr i64, ptr %out, i64 {index}
  store i64 {bits}, ptr %out{n}_{index}"
                    )
                    .unwrap();
                }
                "0".to_owned()
            }
        };
        if self.convention == Convention::Core {
            writeln!(
                self.ir,
                "  %return{n} = insertvalue {{i64, i32}} {{i64 0, i32 {pc}}}, i64 {value}, 0
  ret {{i64, i32}} %return{n}"
            )
            .unwrap();
        } else {
            if self.scalar_result {
                writeln!(self.ir, "  store i64 {value}, ptr %out").unwrap();
            }
            self.publish(n, pc);
        }
        Ok(())
    }

    pub(super) fn direct(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let pc = site.pc;
        let child = self.bodies.get(site.target).and_then(Option::as_ref);
        self.check_result(site.result, child)?;
        if self.convention == Convention::Unbound {
            return self.runtime_call(pc, site.args, site.result, false, cancel);
        }
        let child = child.ok_or_else(|| invalid("missing private LLVM callee"))?;
        let target = core_symbol(site.target);
        let operands = self.arguments(site.args.scalars)?;
        write!(
            self.ir,
            "  %call{pc} = notail call fastcc {{i64, i32}} @{target}(ptr %ctx"
        )
        .unwrap();
        if child.group_result.is_some() {
            self.frame.reserve_reply(site.result);
            self.ir.push_str(", ptr %reply");
        }
        for &id in operands {
            check_cancel(cancel)?;
            let bits = width(self.carrier(id)?)?;
            write!(self.ir, ", i{bits} %v{id}").unwrap();
        }
        writeln!(
            self.ir,
            ")
  %payload{pc} = extractvalue {{i64, i32}} %call{pc}, 0
  %control{pc} = extractvalue {{i64, i32}} %call{pc}, 1
  %failed{pc} = icmp slt i32 %control{pc}, 0
  br i1 %failed{pc}, label %error{pc}, label %continue{pc}
error{pc}:"
        )
        .unwrap();
        self.relay(site)?;
        writeln!(self.ir, "continue{pc}:").unwrap();
        self.unpack_result(pc, site.result)
    }

    pub(super) fn unpack_result(
        &mut self,
        pc: usize,
        result: JitSlot,
    ) -> Result<(), BackendCompileError> {
        match result {
            JitSlot::Empty | JitSlot::Root(_) => {}
            JitSlot::Scalar(id) => self.unpack_word(id, format_args!("%payload{pc}"))?,
            // A successful callback already committed any root into its
            // physical bank. Subsequent root reads use the refreshed base.
            JitSlot::Group(ids, _) => {
                for (index, &id) in ids.as_slice().iter().enumerate() {
                    writeln!(
                        self.ir,
                        "  %reply{pc}_{index} = getelementptr i64, ptr %reply, i64 {index}
  %payload{pc}_{index} = load i64, ptr %reply{pc}_{index}"
                    )
                    .unwrap();
                    self.unpack_word(id, format_args!("%payload{pc}_{index}"))?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn unpack_word(
        &mut self,
        id: u32,
        value: impl Display,
    ) -> Result<(), BackendCompileError> {
        let bits = width(self.carrier(id)?)?;
        if bits == 64 {
            writeln!(self.ir, "  %v{id} = add i64 {value}, 0").unwrap();
        } else {
            writeln!(self.ir, "  %v{id} = trunc i64 {value} to i{bits}").unwrap();
        }
        Ok(())
    }

    // Keep the innermost body and rebase its call word to the nearest
    // physical ancestor. No state is published on a successful edge.
    fn relay(&mut self, site: &DirectCall) -> Result<(), BackendCompileError> {
        let pc = site.pc;
        let origin =
            JitTrapOrigin::encode(site.target, pc).ok_or_else(|| invalid("invalid call origin"))?;
        let high = !JitTrapOrigin::CALLER_MASK;
        let low = origin & JitTrapOrigin::CALLER_MASK;
        writeln!(
            self.ir,
            "  %local{pc} = icmp eq i64 %payload{pc}, 0
  %body{pc} = and i64 %payload{pc}, {high}
  %nested{pc} = or i64 %body{pc}, {low}
  %origin{pc} = select i1 %local{pc}, i64 {origin}, i64 %nested{pc}"
        )
        .unwrap();
        if self.convention == Convention::Core {
            writeln!(
                self.ir,
                "  %relayed{pc} = insertvalue {{i64, i32}} %call{pc}, i64 %origin{pc}, 0
  ret {{i64, i32}} %relayed{pc}"
            )
            .unwrap();
        } else {
            let offset = offset_of!(JitVmCtx, trap_origin);
            writeln!(
                self.ir,
                "  %trap{pc} = getelementptr i8, ptr %ctx, i64 {offset}
  store i64 %origin{pc}, ptr %trap{pc}
  ret i32 %control{pc}"
            )
            .unwrap();
        }
        Ok(())
    }
}
