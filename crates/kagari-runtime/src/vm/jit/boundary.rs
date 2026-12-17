//! Cross the C boundary while the supplying frame is still rooted.
//! VM and native components have independent positions and eligibility.
use crate::{
    code::PreparedFunc,
    heap::GcSlot,
    vm::{
        CallFrame, Execution, Fault, NATIVE_WINDOW, ReturnTo, Returned,
        aggregate::value::Components, call::Reply,
    },
};
use kagari_bytecode::word::ResultSlot;
use kagari_exec::{jit::ComponentHome, layout::transport::GroupLayout};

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
        self.export_entry(frame, body)?;
        if body.values.is_some() {
            self.scratch
                .frames
                .last_mut()
                .ok_or(Fault::InvalidEntry)?
                .destination |= NATIVE_WINDOW;
        }
        let Some(layout) = body.boundary.as_deref() else {
            return Ok(());
        };
        let base = frame.scalar_base as usize;
        let end = base
            .checked_add(layout.extent)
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
        let (prefix, mut dst) = if let Some(capture) = layout.capture {
            let start = base + usize::from(capture);
            self.scratch
                .scalars
                .copy_within(start..start + body.scalar_param_count, start + layout.words);
            (body.stored_captures().ok_or(Fault::InvalidEntry)?.0, start)
        } else {
            (
                body.ref_param_count - layout.inputs.len(),
                base + body.scalar_param_count,
            )
        };
        for (i, &shape) in layout.inputs.iter().enumerate() {
            let r = frame.ref_base as usize + prefix + i;
            let components = self.components(shape, self.scratch.refs[r])?;
            self.scratch.refs[r] = components.root.unwrap_or(GcSlot::NULL);
            let words = components.words.as_slice();
            self.scratch.scalars[dst..dst + words.len()].copy_from_slice(words);
            dst += words.len();
        }
        self.scratch
            .frames
            .last_mut()
            .ok_or(Fault::InvalidEntry)?
            .destination |= NATIVE_WINDOW;
        Ok(())
    }

    /// Canonicalize only this outgoing C call. The caller's lease fixes
    /// the shape even when an ordinary target was replaced after reload.
    pub(super) fn materialize_arguments(
        &mut self,
        inputs: &[GroupLayout],
        refs: usize,
        mut src: usize,
    ) -> Result<(), Fault> {
        for (i, &shape) in inputs.iter().enumerate() {
            self.check_cancel()?;
            let words = Components::read(shape, &self.scratch.scalars[src..], || {
                self.scratch.refs[refs + i]
            })
            .ok_or(Fault::InvalidEntry)?;
            src += words.words.width();
            let value = self.materialize(shape, words)?;
            self.scratch.refs[refs + i] = value;
        }
        Ok(())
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
        if !child.plain_caller_return() {
            self.release_guards_above(self.scratch.frames.len() - 1);
        }
        self.retire_child(child, caller);
        Ok(())
    }

    fn commit_components(
        &mut self,
        caller: CallFrame,
        slot: u32,
        home: ComponentHome,
        components: Components,
    ) -> Result<(), Fault> {
        let body = self.body(caller);
        let words = components.words.as_slice();
        if slot != u32::from(home.logical)
            || slot as usize >= body.local_refs
            || usize::from(home.first) + words.len() > body.native_locals()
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
