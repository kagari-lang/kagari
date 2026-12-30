//! Cross the C boundary while the supplying frame is still rooted.
//! VM and native components have independent positions and eligibility.
use crate::{
    code::PreparedFunc,
    heap::GcSlot,
    vm::{
        CallFrame, Execution, Fault, NATIVE_WINDOW, ReturnTo, Returned, Scratch,
        aggregate::value::Components,
        call::{CallHandoff, Reply},
    },
};
use kagari_bytecode::{verify::frame::Frame, word::ResultSlot};
use kagari_exec::{jit::ComponentHome, layout::transport::GroupLayout};
use std::ops::Range;

/// One synchronous drive owns one completion. The site borrows the pinned
/// caller definition; the protected output is addressed by bank indices so
/// nested admissions can relocate every vector. Never inherit this on reentry.
pub(in crate::vm) struct BridgeSink<'a> {
    pub(super) floor: usize,
    images: usize,
    caller: CallFrame,
    site: &'a PreparedFunc,
    result: ResultSlot,
    home: Option<ComponentHome>,
}

impl<'a> BridgeSink<'a> {
    pub(in crate::vm) fn new(
        scratch: &Scratch,
        caller: CallFrame,
        site: &'a PreparedFunc,
        result: ResultSlot,
    ) -> Self {
        Self {
            floor: scratch.frames.len(),
            images: scratch.images.len(),
            caller,
            site,
            result,
            home: site.native_output(caller.pc),
        }
    }

    pub(super) fn layout(&self) -> Option<GroupLayout> {
        self.home.map(|home| home.layout)
    }
}

/// Both graphs project the same verified application. A retained caller
/// may supply a group absent in the selected body's VM environment.
fn matching_inputs<'a>(
    body: &'a PreparedFunc,
    prefix: usize,
    inputs: &[GroupLayout],
) -> Option<&'a Frame> {
    let map = body.values.as_deref()?;
    inputs
        .iter()
        .enumerate()
        .all(|(i, &shape)| {
            map.home(prefix + i)
                .is_some_and(|home| home.layout.transport == Some(shape))
        })
        .then_some(map)
}

/// The checked contiguous suffix stays in the native caller's window
/// through VM reservation. There is no safepoint between enter and bind.
pub(super) struct VmArguments<'a> {
    map: &'a Frame,
    slots: Range<usize>,
    words: Range<usize>,
}

impl VmArguments<'_> {
    pub(super) fn bind(self, scratch: &mut Scratch, frame: CallFrame) {
        let first = self.map.home(self.slots.start).expect("checked suffix");
        let dst = frame.absolute(first.start).scalars;
        // Ordinary admission can shorten the visible scalar bank, e.g.
        // when no user scalar fixes the child's base to the staged base.
        // The admitted source still resides in the same backing storage.
        let end = scratch.scalars.len();
        scratch.scalars.expose(end.max(self.words.end));
        scratch.scalars.copy_within(self.words, dst);
        scratch.scalars.expose(end);
        for slot in self.slots {
            let cell = frame.ref_base as usize + slot;
            let home = self.map.home(slot).expect("checked suffix");
            if home.layout.width.roots != 0 {
                scratch.refs[frame.absolute(home.start).roots] = scratch.refs[cell];
            }
            scratch.refs[cell] = GcSlot::NULL;
        }
    }
}

impl Execution<'_> {
    /// A VM frame was admitted with the declared parameters. Reserve native
    /// locals before consuming any of them. An unpack performs no GC.
    pub(in crate::vm) fn enter_native_window(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
    ) -> Result<(), Fault> {
        if frame.native_window() {
            return Ok(());
        }
        if body.boundary.is_none() && body.values.is_none() {
            return Ok(());
        }
        let base = frame.scalar_base as usize;
        let end = base
            .checked_add(body.native_extent())
            .ok_or(Fault::StackOverflow)?;
        let scratch = &mut *self.scratch;
        if end > scratch.scalars.len() {
            scratch.reserve_chain(
                [scratch.refs.len(), end],
                scratch.frames.len(),
                scratch.images.len(),
                self.limits,
            )?;
            scratch.scalars.expose(end);
        }
        if let Some(layout) = body.boundary.as_deref() {
            let prefix = if layout.capture.is_some() {
                body.stored_captures().ok_or(Fault::InvalidEntry)?.0
            } else {
                body.ref_param_count - layout.inputs.len()
            };
            let direct = matching_inputs(body, prefix, &layout.inputs);
            let keep = if direct.is_some() {
                prefix..prefix + layout.inputs.len()
            } else {
                0..0
            };
            self.export_entry(frame, body, keep)?;

            // VM homes follow all ordinary locals in parameter order. Move
            // the complete suffix down before rotating captured arguments
            // ahead of user scalars, so even overlapping spans stay intact.
            let start = base + usize::from(layout.capture.unwrap_or_default());
            let mut dst = start + body.scalar_param_count;
            for (i, &shape) in layout.inputs.iter().enumerate() {
                self.check_cancel()?;
                let slot = prefix + i;
                let r = frame.ref_base as usize + slot;
                let parts = if self.scratch.refs[r].is_null() {
                    let home = direct
                        .and_then(|map| map.home(slot))
                        .ok_or(Fault::InvalidEntry)?;
                    let src = frame.absolute(home.start);
                    Components::read(shape, &self.scratch.scalars[src.scalars..], || {
                        self.scratch.refs[src.roots]
                    })
                    .ok_or(Fault::InvalidEntry)?
                } else {
                    self.components(shape, self.scratch.refs[r])?
                };
                self.validate_component_root(&parts)?;
                self.scratch.refs[r] = parts.root.unwrap_or(GcSlot::NULL);
                let words = parts.words.as_slice();
                self.scratch.scalars[dst..dst + words.len()].copy_from_slice(words);
                dst += words.len();
            }
            if layout.capture.is_some() {
                self.scratch.scalars[start..dst].rotate_right(layout.words);
            }
        } else {
            self.export_entry(frame, body, 0..0)?;
        }
        self.scratch
            .refs
            .truncate(frame.ref_base as usize + body.bank_extents[0]);
        self.scratch.scalars.expose(end);
        self.scratch
            .frames
            .last_mut()
            .ok_or(Fault::InvalidEntry)?
            .destination |= NATIVE_WINDOW;
        Ok(())
    }

    /// A declined machine entry can consume its verified VM homes.
    /// Otherwise convert only at an incompatible binding, while the
    /// caller's lease and published outgoing window still own the value.
    pub(super) fn adapt_arguments<'a>(
        &mut self,
        inputs: &[GroupLayout],
        body: &'a PreparedFunc,
        [refs, scalars]: [usize; 2],
        native: bool,
    ) -> Result<Option<VmArguments<'a>>, Fault> {
        let prefix = body.ref_param_count - inputs.len();
        let map = if native {
            None
        } else {
            matching_inputs(body, prefix, inputs)
        };
        let first = scalars + body.scalar_param_count;
        let mut src = first;
        for (i, &shape) in inputs.iter().enumerate() {
            self.check_cancel()?;
            let cell = refs + prefix + i;
            let parts = Components::read(shape, &self.scratch.scalars[src..], || {
                self.scratch.refs[cell]
            })
            .ok_or(Fault::InvalidEntry)?;
            self.validate_component_root(&parts)?;
            src += parts.words.width();
            if map.is_none() {
                let value = self.materialize(shape, parts)?;
                self.scratch.refs[cell] = value;
            }
        }
        Ok(map.map(|map| VmArguments {
            map,
            slots: prefix..body.ref_param_count,
            words: first..src,
        }))
    }

    /// The approved reference component is a script struct. An empty
    /// alternative has already been checked against the discriminator.
    pub(super) fn validate_component_root(&self, parts: &Components) -> Result<(), Fault> {
        // SAFETY: the return frame or provider published a live same-actor
        // edge. Only an initialized root bank can supply this component.
        if let Some(root) = parts.root
            && !root.is_null()
            && unsafe { self.heap.struct_tag(root) }.is_none()
        {
            return Err(Fault::InvalidEntry);
        }
        Ok(())
    }

    /// Only a Host, a static or an incompatible consumer needs a managed
    /// machine result. Its returning frame is still live across allocation.
    pub(in crate::vm) fn managed_reply(&mut self, reply: Reply) -> Result<Returned, Fault> {
        match reply {
            Reply::Value(value) => Ok(value),
            Reply::Components(parts) => {
                let frame = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
                let shape = self
                    .body(frame)
                    .native_result()
                    .ok_or(Fault::InvalidEntry)?;
                self.materialize(shape, parts).map(Returned::Ref)
            }
        }
    }

    /// A synchronous VM child may finish directly into a machine call.
    /// Root entries and Host reentry have no reference destination.
    pub(in crate::vm) fn vm_reply(
        &self,
        frame: CallFrame,
        body: &PreparedFunc,
        src: usize,
        layout: GroupLayout,
    ) -> Result<Option<Components>, Fault> {
        let ReturnTo::Caller(ResultSlot::Ref(_)) = frame.destination() else {
            return Ok(None);
        };
        let Some(home) = body.values.as_ref().and_then(|map| map.home(src)) else {
            return Ok(None);
        };
        if home.layout.transport == Some(layout) {
            let source = frame.absolute(home.start);
            let parts = Components::read(layout, &self.scratch.scalars[source.scalars..], || {
                self.scratch.refs[source.roots]
            })
            .ok_or(Fault::InvalidEntry)?;
            self.validate_component_root(&parts)?;
            return Ok(Some(parts));
        }
        Ok(None)
    }

    /// Commit only after the supplier's complete group and the actual
    /// destination have been checked. A retained caller may have a
    /// different transport from the currently selected machine body.
    pub(in crate::vm) fn return_reply(
        &mut self,
        sink: BridgeSink<'_>,
        reply: Reply,
    ) -> Result<Reply, Fault> {
        let child = *self
            .scratch
            .frames
            .get(sink.floor)
            .ok_or(Fault::InvalidEntry)?;
        if self.scratch.frames.len() != sink.floor + 1
            || self.scratch.images.len() != sink.images + usize::from(child.image != 0)
            || !matches!(child.destination(), ReturnTo::Caller(dst) if dst == sink.result)
        {
            return Err(Fault::InvalidEntry);
        }
        let caller = sink.caller;
        let locals = [sink.site.local_refs, sink.site.native_locals()];
        let committed = match (sink.home, reply) {
            (Some(home), Reply::Components(parts))
                if !child.native_window()
                    || self.body(child).native_result() == Some(home.layout) =>
            {
                let ResultSlot::Ref(slot) = sink.result else {
                    return Err(Fault::InvalidEntry);
                };
                self.write_components(caller, locals, slot, home, parts)?;
                Reply::Components(parts)
            }
            (home, reply) => {
                let value = self.managed_reply(reply)?;
                if let Some(home) = home {
                    let (Returned::Ref(root), ResultSlot::Ref(slot)) = (value, sink.result) else {
                        return Err(Fault::InvalidEntry);
                    };
                    let parts = self.components(home.layout, root)?;
                    self.validate_component_root(&parts)?;
                    self.write_components(caller, locals, slot, home, parts)?;
                    Reply::Components(parts)
                } else {
                    self.scratch.registers(caller).commit_result(
                        self.heap,
                        None,
                        sink.result,
                        value,
                    )?;
                    Reply::Value(value)
                }
            }
        };
        self.release_child(child, CallHandoff::new(sink.site, caller, [0, 0]));
        Ok(committed)
    }

    /// A native entry made by the interpreter supplies an ordinary VM child.
    pub(in crate::vm) fn return_vm_child(
        &mut self,
        child: CallFrame,
        reply: Reply,
    ) -> Result<Reply, Fault> {
        let caller = self.scratch.frames[self.scratch.frames.len() - 2];
        if let Reply::Components(parts) = reply
            && let ReturnTo::Caller(ResultSlot::Ref(slot)) = child.destination()
            && let Some(home) = self
                .body(caller)
                .values
                .as_ref()
                .and_then(|m| m.home(slot as usize))
            && let Some(shape) = self.body(child).native_result()
            && home.layout.transport == Some(shape)
        {
            let start = caller.absolute(home.start);
            let words = parts.words.as_slice();
            self.scratch.scalars[start.scalars..start.scalars + words.len()].copy_from_slice(words);
            if let Some(root) = parts.root {
                self.scratch.refs[start.roots] = root;
            }
            self.scratch.refs[caller.ref_base as usize + slot as usize] = GcSlot::NULL;
            self.retire_child(child, self.call_handoff(caller, [0, 0]));
            return Ok(reply);
        }
        let returned = self.managed_reply(reply)?;
        self.return_to_caller(child, returned)
    }

    /// Until conversion succeeds the caller still owns its old value.
    /// The child frame or Native adapter keeps the managed result live.
    pub(in crate::vm) fn commit_managed(
        &mut self,
        caller: CallFrame,
        home: ComponentHome,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<Reply, Fault> {
        let (Returned::Ref(value), ResultSlot::Ref(slot)) = (returned, result) else {
            return Err(Fault::InvalidEntry);
        };
        let components = self.components(home.layout, value)?;
        self.validate_component_root(&components)?;
        self.commit_components(caller, slot, home, components)?;
        Ok(Reply::Components(components))
    }

    /// A published private child finishes in the native caller's result
    /// area without allocating a temporary managed object.
    pub(in crate::vm) fn finish_components(
        &mut self,
        child: CallFrame,
        words: Components,
    ) -> Result<(), Fault> {
        let caller = self.scratch.frames[self.scratch.frames.len() - 2];
        let home = self
            .body(caller)
            .native_output(caller.pc)
            .ok_or(Fault::InvalidEntry)?;
        let ReturnTo::Caller(ResultSlot::Ref(slot)) = child.destination() else {
            return Err(Fault::InvalidEntry);
        };
        if self.body(child).native_result() != Some(home.layout) {
            return Err(Fault::InvalidEntry);
        }
        self.commit_components(caller, slot, home, words)?;
        self.retire_child(child, self.call_handoff(caller, [0, 0]));
        Ok(())
    }

    pub(in crate::vm) fn commit_components(
        &mut self,
        caller: CallFrame,
        slot: u32,
        home: ComponentHome,
        components: Components,
    ) -> Result<(), Fault> {
        let body = self.body(caller);
        let locals = [body.local_refs, body.native_locals()];
        self.write_components(caller, locals, slot, home, components)
    }

    fn write_components(
        &mut self,
        caller: CallFrame,
        [refs, scalars]: [usize; 2],
        slot: u32,
        home: ComponentHome,
        components: Components,
    ) -> Result<(), Fault> {
        let words = components.words.as_slice();
        if slot != u32::from(home.logical)
            || slot as usize >= refs
            || usize::from(home.first) + words.len() > scalars
            || home.layout.width() != words.len()
            || home.layout.has_root() != components.root.is_some()
        {
            return Err(Fault::InvalidEntry);
        }
        let start = caller.scalar_base as usize + usize::from(home.first);
        self.scratch.refs[caller.ref_base as usize + slot as usize] =
            components.root.unwrap_or(GcSlot::NULL);
        self.scratch.scalars[start..start + words.len()].copy_from_slice(words);
        Ok(())
    }
}
