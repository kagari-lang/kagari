//! Conversions are confined to genuine layout boundaries. Compact cells
//! for component locals are vacant between operations. A conversion
//! always checks a complete incoming value before replacing the old one.
use super::value::Value;
use crate::{
    code::{CodeLease, PreparedFunc},
    heap::{GcHeap, GcSlot},
    vm::{CallFrame, Execution, Fault, Scratch, scratch::Registers},
};
use kagari_bytecode::verify::frame::{Access, Home};
use kagari_exec::layout::frame::Layout;
use std::sync::Arc;

impl Registers<'_> {
    #[inline]
    fn receive(&mut self, heap: &GcHeap, home: &Home, cell: usize) -> Result<(), Fault> {
        let slot = self.refs[cell];
        Value::unpack_into(heap, &home.layout, slot, home.start, self)?;
        self.refs[cell] = GcSlot::NULL;
        Ok(())
    }

    /// Host entries, closure/Future prefixes and C callbacks arrive with
    /// checked managed arguments. A VM handoff has already copied components.
    #[inline]
    pub(in crate::vm) fn import_inputs(
        &mut self,
        heap: &GcHeap,
        body: &PreparedFunc,
    ) -> Result<(), Fault> {
        if let Some(map) = &body.values {
            for &slot in &map.inputs {
                let cell = usize::from(slot);
                if !self.refs[cell].is_null() {
                    self.receive(heap, map.home(cell).expect("verified input"), cell)?;
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::vm) fn complete_effect(
        &mut self,
        heap: &GcHeap,
        body: &PreparedFunc,
        access: &Access,
    ) -> Result<(), Fault> {
        if let Some(out) = access.output {
            let cell = usize::from(out);
            let home = body
                .values
                .as_ref()
                .and_then(|map| map.home(cell))
                .expect("result home");
            self.receive(heap, home, cell)?;
        }
        for input in &access.inputs {
            self.refs[usize::from(input.cell)] = GcSlot::NULL;
        }
        if access.consumes {
            self.clear_args(body);
        }
        Ok(())
    }
}

impl Scratch {
    pub(in crate::vm) fn import_entry(
        &mut self,
        heap: &GcHeap,
        active: &Arc<CodeLease>,
        frame: CallFrame,
    ) -> Result<(), Fault> {
        let body = frame
            .lease(active, &self.images)
            .body(frame.body)
            .ok_or(Fault::InvalidEntry)?;
        let mut registers = Registers {
            refs: &mut self.refs[frame.ref_base as usize..],
            scalars: &mut self.scalars[frame.scalar_base as usize..],
        };
        registers.import_inputs(heap, body)
    }

    pub(in crate::vm) fn receive_result(
        &mut self,
        heap: &GcHeap,
        active: &Arc<CodeLease>,
        frame: CallFrame,
        slot: usize,
        root: GcSlot,
    ) -> Result<(), Fault> {
        if !frame.native_window()
            && let Some(home) = frame
                .lease(active, &self.images)
                .body(frame.body)
                .and_then(|body| body.values.as_ref())
                .and_then(|map| map.home(slot))
        {
            let mut registers = Registers {
                refs: &mut self.refs[frame.ref_base as usize..],
                scalars: &mut self.scalars[frame.scalar_base as usize..],
            };
            Value::unpack_into(heap, &home.layout, root, home.start, &mut registers)?;
            registers.refs[slot] = GcSlot::NULL;
        } else {
            self.refs[frame.ref_base as usize + slot] = root;
        }
        Ok(())
    }
}

impl Execution<'_> {
    /// Source edges stay in the mapped frame until all checks, the single
    /// poll and all allocations have completed. Never publish a partial tail.
    fn pack_value(&mut self, layout: &Layout, value: Value) -> Result<GcSlot, Fault> {
        let charge = value.charge(self.heap, layout)?;
        // SAFETY: before calling, the VM has published the operand or
        // the intact whole frame. Allocation after this poll cannot collect.
        unsafe { self.poll_heap(charge)? };
        value.pack(self.heap, layout)
    }

    /// A retained closure may take an application that was absent in
    /// its own image. Compare only after selecting the actual callee.
    /// Preserve matching spans across updates, including shifted prefixes.
    pub(in crate::vm) fn prepare_arguments(
        &mut self,
        caller: CallFrame,
        callee: Option<&PreparedFunc>,
        base: u32,
        prefix: usize,
    ) -> Result<(), Fault> {
        if caller.native_window() || self.body(caller).values.is_none() {
            return Ok(());
        }
        let lease = Arc::clone(self.frame_lease(caller));
        let from = lease.body(caller.body).expect("selected caller");
        let storage = from.values.as_deref().expect("mapped caller");
        let Some(access) = from.access(caller.pc) else {
            return Ok(());
        };
        for &input in &access.inputs {
            let cell = usize::from(input.cell);
            let (start, layout) = storage.source(input);
            let target = cell - base as usize + prefix;
            if let Some(to) = callee
                .and_then(|body| body.values.as_deref())
                .and_then(|map| map.home(target))
                && to.layout.as_ref() == layout
            {
                continue;
            }
            // Keep the dynamic receiver alive until the new frame owns
            // its captures. Several conversions can each trigger a GC.
            self.publish_pc(caller.pc);
            let registers = self.scratch.registers(caller);
            let value = Value::load(start, layout.width, registers.refs, registers.scalars);
            let root = self.pack_value(layout, value)?;
            self.scratch.refs[caller.ref_base as usize + cell] = root;
        }
        Ok(())
    }

    pub(in crate::vm) fn export_inputs(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        access: &Access,
    ) -> Result<(), Fault> {
        let map = body.values.as_deref().expect("component frame");
        for &input in &access.inputs {
            let (start, layout) = map.source(input);
            let registers = self.scratch.registers(frame);
            let value = Value::load(start, layout.width, registers.refs, registers.scalars);
            let root = self.pack_value(layout, value)?;
            self.scratch.refs[frame.ref_base as usize + usize::from(input.cell)] = root;
        }
        Ok(())
    }

    /// Do this only after the machine entry was selected. The external
    /// C window is then the sole owner of the activation's arguments.
    pub(in crate::vm) fn export_entry(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
    ) -> Result<(), Fault> {
        let Some(map) = &body.values else {
            return Ok(());
        };
        for &slot in &map.inputs {
            let cell = usize::from(slot);
            let r = frame.ref_base as usize + cell;
            if self.scratch.refs[r].is_null() {
                let home = map.home(cell).expect("verified input");
                let value = self.scratch.registers(frame).value(home);
                self.scratch.refs[r] = self.pack_value(&home.layout, value)?;
            }
        }
        self.scratch
            .refs
            .truncate(frame.ref_base as usize + body.bank_extents[0]);
        self.scratch
            .scalars
            .expose(frame.scalar_base as usize + body.bank_extents[1]);
        Ok(())
    }

    pub(in crate::vm) fn reference_result(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        src: usize,
    ) -> Result<GcSlot, Fault> {
        if let Some(home) = body.values.as_ref().and_then(|map| map.home(src)) {
            let value = self.scratch.registers(frame).value(home);
            return self.pack_value(&home.layout, value);
        }
        Ok(self.scratch.refs[frame.ref_base as usize + src])
    }
}
