//! Keep the pointer-based Compact ABI at the exported boundary. The
//! internal return carries scalar bits and the return PC, or a trap
//! origin and a flagged status. Scalar groups use a caller-owned area
//! on both routes. Only the public entry appends a completion word.
use super::{Entry, Function, width};
use crate::{core_symbol, invalid};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        check_cancel,
        graph::Poll,
        physical::call::{self, Input},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::ValueType},
    jit::{DirectCall, JitBody, JitCapacity, JitSlot, JitTrapOrigin, JitVmCtx, ScalarSnapshot},
    layout::transport::ScalarGroup,
    native_bundle::static_symbol,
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
            "\ndefine internal fastcc {{i64, i64}} @{}(ptr %ctx",
            core_symbol(index as usize)
        )
        .unwrap();
        self.parameters(cancel)?;
        self.ir.push_str(") nounwind uwtable {\nentry:\n");
        self.context(self.has_polls, false);
        Ok(())
    }

    fn parameters(&mut self, cancel: &CancellationToken) -> Result<(), BackendCompileError> {
        for input in self.placement.core.expect("scheduled core").inputs() {
            check_cancel(cancel)?;
            match input {
                Input::Context => {}
                Input::Reply => self.ir.push_str(", ptr %out"),
                Input::Scalar(id) => {
                    let bits = width(self.carrier(id as u32)?)?;
                    write!(self.ir, ", i{bits} %v{id}").unwrap();
                }
                _ => return Err(invalid("unsupported offline handoff")),
            }
        }
        Ok(())
    }

    fn context(&mut self, polls: bool, banks: bool) {
        if polls {
            let offset = offset_of!(JitVmCtx, cancel_flag);
            writeln!(self.ir, "  %signal_addr = getelementptr i8, ptr %ctx, i64 {offset}\n  %cancel_flag = load ptr, ptr %signal_addr").unwrap();
        }
        if polls || banks {
            // The invocation outlives every callback. Only its borrowed
            // bank projections change across a collecting transfer.
            self.ir.push_str("  %runtime = load ptr, ptr %ctx\n");
        }
        if banks {
            self.frame.allocate(self.ir);
        }
    }

    pub(super) fn begin_entry(
        &mut self,
        index: u32,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        if self.entry == Entry::General {
            writeln!(
                self.ir,
                "\ndefine internal i32 @general_{index}(ptr %ctx, ptr %incoming, ptr %out) alwaysinline nounwind uwtable {{"
            )
            .unwrap();
        } else {
            writeln!(
                self.ir,
                "\ndefine i32 @{}(ptr %ctx, ptr %incoming, ptr %out) nounwind uwtable {{",
                static_symbol(index, self.requires_core)
            )
            .unwrap();
        }
        if self.entry == Entry::Current {
            let offset = offset_of!(JitVmCtx, capacity);
            let current = JitCapacity::CURRENT.bits();
            writeln!(
                self.ir,
                "guard:
  %permission = getelementptr i8, ptr %ctx, i64 {offset}
  %capacity = load i64, ptr %permission
  %current = icmp eq i64 %capacity, {current}
  br i1 %current, label %entry, label %general
general:
  %status_general = notail call i32 @general_{index}(ptr %ctx, ptr %incoming, ptr %out)
  ret i32 %status_general"
            )
            .unwrap();
        }
        let restarts = self.frame.has_restarts();
        let label = if restarts { "prologue" } else { "entry" };
        writeln!(self.ir, "{label}:").unwrap();
        self.context(
            self.placement.core.is_none() && self.has_polls,
            self.placement.physical || self.body.banked(),
        );
        if !self.placement.physical && self.body.banked() {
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
            "  %pair = notail call fastcc {{i64, i64}} @{}(ptr %ctx",
            core_symbol(index as usize)
        )
        .unwrap();
        self.parameters(cancel)?;
        let origin = offset_of!(JitVmCtx, trap_origin);
        writeln!(
            self.ir,
            ")\n  %value = extractvalue {{i64, i64}} %pair, 0
  %control = extractvalue {{i64, i64}} %pair, 1
  %low = trunc i64 %control to i32
  %ok = icmp sge i32 %low, 0
  br i1 %ok, label %success, label %failure
failure:
  %origin = getelementptr i8, ptr %ctx, i64 {origin}
  store i64 %value, ptr %origin
  %high = lshr i64 %control, 32
  %status = trunc i64 %high to i32
  ret i32 %status
success:"
        )
        .unwrap();
        if self.scalar_result {
            self.ir.push_str("  store i64 %value, ptr %out\n");
        }
        writeln!(
            self.ir,
            "  %return_pc = sub i64 %control, {}",
            call::PC_BIAS
        )
        .unwrap();
        self.publish("", "%return_pc");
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
                    if self.placement.core.is_some() {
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
        // Only an entry without collecting or reentrant calls holds roots
        // in SSA. Publish the
        // verified home before completing the scalar part of the same result.
        if !self.placement.physical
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
        if self.placement.core.is_some() {
            let code = call::success(pc, None);
            writeln!(
                self.ir,
                "  %return{n} = insertvalue {{i64, i64}} {{i64 0, i64 {code}}}, i64 {value}, 0
  ret {{i64, i64}} %return{n}"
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
        poll: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let pc = site.pc;
        let child = self.bodies.get(site.target).and_then(Option::as_ref);
        self.check_result(site.result, child)?;
        if self.placement.physical {
            return self.runtime_call(pc, site.args, site.result, false, cancel);
        }
        if poll && let Some(site) = Poll::Call(pc).enabled() {
            self.poll(format_args!("call{pc}"), site)?;
        }
        let child = child.ok_or_else(|| invalid("missing private LLVM callee"))?;
        let target = core_symbol(site.target);
        let operands = self.arguments(site.args.scalars)?;
        write!(
            self.ir,
            "  %call{pc} = notail call fastcc {{i64, i64}} @{target}(ptr %ctx"
        )
        .unwrap();
        let handoff =
            self.placement.callees[site.target].ok_or_else(|| invalid("missing LLVM core"))?;
        if operands.len() != child.param_count {
            return Err(invalid("invalid private argument count"));
        }
        for input in handoff.inputs() {
            check_cancel(cancel)?;
            match input {
                Input::Context => {}
                Input::Reply => {
                    self.frame.reserve_reply(site.result);
                    self.ir.push_str(", ptr %reply");
                }
                Input::Scalar(n) => {
                    let id = operands[n];
                    let ty = self.carrier(id)?;
                    if ty != child.slots[n] {
                        return Err(invalid("mismatched private parameter"));
                    }
                    let bits = width(ty)?;
                    write!(self.ir, ", i{bits} %v{id}").unwrap();
                }
                _ => return Err(invalid("unsupported offline handoff")),
            }
        }
        writeln!(
            self.ir,
            ")
  %payload{pc} = extractvalue {{i64, i64}} %call{pc}, 0
  %control{pc} = extractvalue {{i64, i64}} %call{pc}, 1
  %low{pc} = trunc i64 %control{pc} to i32
  %failed{pc} = icmp slt i32 %low{pc}, 0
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
        if self.placement.core.is_some() {
            writeln!(
                self.ir,
                "  %relayed{pc} = insertvalue {{i64, i64}} %call{pc}, i64 %origin{pc}, 0
  ret {{i64, i64}} %relayed{pc}"
            )
            .unwrap();
        } else {
            let offset = offset_of!(JitVmCtx, trap_origin);
            writeln!(
                self.ir,
                "  %trap{pc} = getelementptr i8, ptr %ctx, i64 {offset}
  store i64 %origin{pc}, ptr %trap{pc}
  %high{pc} = lshr i64 %control{pc}, 32
  %status{pc} = trunc i64 %high{pc} to i32
  ret i32 %status{pc}"
            )
            .unwrap();
        }
        Ok(())
    }
}
