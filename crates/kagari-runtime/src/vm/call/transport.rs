//! A direct caller pins its own argument and result placement. A managed
//! consumer or a newer implementation can require a different carrier.
//! Only that edge converts, after selecting the current body.

use kagari_bytecode::word::{
    Opcode, ResultSlot,
    read::{Dispatch, PreparedInstruction},
};
use kagari_exec::{
    ids::FunctionRef,
    layout::transport::{GroupLayout, WideEnum},
};

use super::{CallHandoff, ScriptCall};
use crate::{
    code::PreparedFunc,
    heap::GcSlot,
    vm::{CallFrame, Execution, Fault, ReturnTo, Returned, group::GroupValue},
};

impl Execution<'_> {
    /// Ordinary parameters in both banks stay in place. A split ingress
    /// appends words for the grouped reference suffix in declaration order.
    #[inline(never)]
    pub(in crate::vm) fn admit_adapted_direct(
        &mut self,
        mut handoff: CallHandoff,
        original: &PreparedFunc,
        target: ScriptCall<'_, '_>,
        instruction: &PreparedInstruction,
        from_native: bool,
    ) -> Result<CallFrame, Fault> {
        let current = target.body;
        let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
        let mut before = original.group_params();
        let mut inputs = [original.ref_param_count, original.scalar_param_count];
        if instruction.dispatch == Dispatch::SplitDirect {
            // This site already uses managed arguments, even in its own
            // image. The current generation may now accept them directly.
            if before.is_empty() {
                return Err(Fault::InvalidEntry);
            }
            inputs = [
                original.ordinary_ref_params() + before.len(),
                inputs[1] - original.group_param_words(),
            ];
            before = &[];
        }
        let after = current.group_params();
        if before == after {
            if inputs != [current.ref_param_count, current.scalar_param_count] {
                return Err(Fault::InvalidEntry);
            }
            return self.admit_script_call(handoff, target, result, from_native);
        }

        // An absent window has no meaningful base. Use the beginning of
        // that outgoing bank when the new implementation needs it.
        let [refs, scalars] = handoff.arguments;
        // Reload preserves every old aggregate layout but may add one
        // for a previously opaque parameter. A longer suffix therefore
        // ends in the exact same groups as the old caller already staged.
        let split = if !after.is_empty() {
            let added = after.strip_suffix(before).ok_or(Fault::InvalidEntry)?;
            let (prefix, shared) = if before.is_empty() {
                (inputs[0], 0)
            } else {
                (original.ordinary_ref_params(), original.group_param_words())
            };
            let ordinary = inputs[1] - shared;
            if prefix != current.ordinary_ref_params() + added.len()
                || ordinary + current.group_param_words() != current.scalar_param_count
            {
                return Err(Fault::InvalidEntry);
            }
            if inputs[1] == 0 {
                handoff.arguments[1] = handoff.outgoing[1];
            }
            Some((added, ordinary, shared))
        } else {
            if current.ref_param_count != original.ordinary_ref_params() + before.len()
                || current.scalar_param_count + original.group_param_words()
                    != original.scalar_param_count
            {
                return Err(Fault::InvalidEntry);
            }
            if original.ref_param_count == 0 {
                handoff.arguments[0] = handoff.outgoing[0];
            }
            None
        };
        let reserved =
            handoff.reserve(self.scratch, target, ReturnTo::Caller(result), self.limits)?;
        self.check_reserved_call_stack(&reserved, from_native)?;

        if let Some((added, ordinary, shared)) = split {
            let dst = reserved.frame.scalar_base as usize + ordinary;
            let limit = dst + current.group_param_words();
            let end = self.scratch.scalars.len();
            self.scratch.scalars.expose(end.max(limit));
            if shared != 0 {
                // Shift only after admission. The ranges may overlap.
                self.scratch
                    .scalars
                    .copy_within(dst..dst + shared, limit - shared);
            }
            if let Err(fault) =
                self.split_arguments(added, refs + current.ordinary_ref_params(), dst)
            {
                self.scratch.scalars.expose(end);
                return Err(fault);
            }
        } else {
            let dst = reserved.frame.ref_base as usize + original.ordinary_ref_params();
            let end = self.scratch.refs.len();
            // The ordinary prefix stays rooted even while boxing allocates.
            // Mixed groups already occupy the suffix and keep each source
            // rooted until replaced by its checked box.
            if !before[0].has_root() {
                self.scratch.reset_ref_tail(dst, dst + before.len());
            }
            if let Err(fault) =
                self.box_arguments(before, scalars + current.scalar_param_count, dst)
            {
                self.scratch.reset_ref_tail(dst, end);
                return Err(fault);
            }
        }
        Ok(reserved.enter(self.scratch))
    }

    fn split_arguments(
        &mut self,
        shapes: &[GroupLayout],
        refs: usize,
        mut dst: usize,
    ) -> Result<(), Fault> {
        for (i, &shape) in shapes.iter().enumerate() {
            self.check_cancel()?;
            let words = self.split_group(shape, self.scratch.refs[refs + i])?;
            if let Some(root) = words.root() {
                self.scratch.refs[refs + i] = root;
            }
            words.write_scalars(&mut self.scratch.scalars[dst..]);
            dst += words.width();
        }
        Ok(())
    }

    fn box_arguments(
        &mut self,
        shapes: &[GroupLayout],
        mut src: usize,
        dst: usize,
    ) -> Result<(), Fault> {
        for (i, &shape) in shapes.iter().enumerate() {
            self.check_cancel()?;
            let words = GroupValue::read(shape, &self.scratch.scalars[src..], || {
                self.scratch.refs[dst + i]
            })
            .ok_or(Fault::InvalidEntry)?;
            src += words.width();
            // The caller still owns this entire outgoing root window.
            // Publish each result before the next allocation can collect.
            self.scratch.refs[dst + i] = self.box_group(shape, words)?;
        }
        Ok(())
    }

    /// The callee still owns its live result. Complete any allocation before
    /// writing the caller's first lane or retiring the returning frame.
    pub(super) fn adapt_result(
        &mut self,
        frame: CallFrame,
        caller: CallFrame,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<Returned, Fault> {
        let call = self.body(caller).record(caller.pc);
        if call.opcode() != Opcode::CallDirect || call.direct_result() != Some(result) {
            return Err(Fault::InvalidEntry);
        }
        let slot = FunctionRef::new(call.extension().function_target() as usize);
        let managed = call.dispatch == Dispatch::ManagedDirect;
        let (index, current) = self
            .image
            .code
            .direct_target(slot, managed)
            .ok_or(Fault::InvalidEntry)?;
        if frame.image != 0 || index != frame.body {
            return Err(Fault::InvalidEntry);
        }
        let (_, original) = self
            .frame_lease(caller)
            .direct_target(slot, managed)
            .ok_or(Fault::InvalidEntry)?;
        match (returned, original.group_result(), current.group_result()) {
            (Returned::Group(words), _, Some(shape)) if matches!(result, ResultSlot::Ref(_)) => {
                self.box_group(shape, words).map(Returned::Ref)
            }
            (Returned::Ref(value), Some(shape), None)
                if caller.image != 0 && matches!(result, ResultSlot::Scalar(_)) =>
            {
                self.split_group(shape, value).map(Returned::Group)
            }
            _ => Err(Fault::InvalidEntry),
        }
    }

    pub(in crate::vm) fn box_group(
        &mut self,
        shape: GroupLayout,
        words: GroupValue,
    ) -> Result<GcSlot, Fault> {
        // Both a returning frame and an adapted argument supplied a
        // complete, checked value. Validate the destination layout too.
        if shape.width() != words.width() || shape.has_root() != words.root().is_some() {
            return Err(Fault::InvalidAggregateLayout);
        }
        match (shape, words) {
            (GroupLayout::Enum(layout), GroupValue::Pair([tag, bits])) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                self.enum_leaf(tag, layout.has_payload(tag).then_some(bits), false)
            }
            (GroupLayout::Nested { outer, inner }, GroupValue::Triple([tag, child, bits])) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                match outer.nested_width(u64::from(tag)) {
                    Some(0) => self.enum_leaf(tag, None, false),
                    Some(1) => self.enum_leaf(tag, Some(bits), false),
                    Some(2) => {
                        let child =
                            u16::try_from(child).map_err(|_| Fault::InvalidAggregateLayout)?;
                        self.wrapped_enum_leaf(tag, child, inner.has_payload(child).then_some(bits))
                    }
                    _ => Err(Fault::InvalidAggregateLayout),
                }
            }
            (GroupLayout::RootTuple { .. }, GroupValue::RootOne(scalars, root)) => {
                self.poll_tail([1, 1])?;
                // SAFETY: the original argument, watched local or returning
                // frame still protects this edge through the allocation.
                Ok(unsafe { self.heap.alloc_tuple(&[root], &scalars) }?)
            }
            (GroupLayout::RootEnum { root_tag, .. }, GroupValue::RootTwo([tag, bits], root)) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                if tag != root_tag {
                    return self.enum_leaf(tag, Some(bits), false);
                }
                self.poll_tail([1, 0])?;
                // SAFETY: the checked struct component is protected by its
                // original bank. No collection intervenes before publication.
                Ok(unsafe { self.heap.alloc_edge(tag, root) }?)
            }
            (GroupLayout::Tuple(_), words) => {
                self.poll_tail([0, words.width()])?;
                // SAFETY: every member is scalar, with no managed edges.
                Ok(unsafe { self.heap.alloc_tuple(&[], words.as_slice()) }?)
            }
            _ => Err(Fault::InvalidAggregateLayout),
        }
    }

    pub(in crate::vm) fn split_group(
        &self,
        shape: GroupLayout,
        value: GcSlot,
    ) -> Result<GroupValue, Fault> {
        let invalid = Fault::InvalidAggregateLayout;
        let words = match shape {
            GroupLayout::Enum(layout) => GroupValue::Pair(self.split_wide(layout, value)?),
            GroupLayout::Nested { outer, inner } => {
                let mut inline = 0;
                // SAFETY: the argument window or returning frame roots the
                // wrapper and its child throughout these non-collecting reads.
                let (tag, edges, fields) = unsafe {
                    (
                        self.heap.layout_tag(value)?,
                        self.heap.refs(value)?,
                        self.heap.value_scalars(value, &mut inline)?,
                    )
                };
                let [child, bits] = match (outer.nested_width(u64::from(tag)), edges, fields) {
                    (Some(0), [], []) => [0, 0],
                    (Some(1), [], [bits]) => [0, *bits],
                    (Some(2), [edge], []) => self.split_wide(inner, *edge)?,
                    _ => return Err(invalid),
                };
                GroupValue::Triple([u64::from(tag), child, bits])
            }
            GroupLayout::RootEnum { root_tag, .. } => {
                // SAFETY: the checked wrapper is live in the staged window
                // or returning frame. Neither alternative is immediate.
                let (tag, edges, fields) = unsafe {
                    (
                        self.heap.layout_tag(value)?,
                        self.heap.refs(value)?,
                        self.heap.scalars(value)?,
                    )
                };
                let (bits, root) = match (tag == root_tag, edges, fields) {
                    (true, [edge], []) => (0, *edge),
                    (false, [], [bits]) => (*bits, GcSlot::NULL),
                    _ => return Err(invalid),
                };
                return GroupValue::read(shape, &[u64::from(tag), bits], || root).ok_or(invalid);
            }
            GroupLayout::Tuple(_) | GroupLayout::RootTuple { .. } => {
                // SAFETY: the managed argument or returning frame keeps the
                // tuple live through both reads. No collection intervenes.
                let (edges, fields) = unsafe {
                    (
                        self.heap
                            .tuple_refs(value)
                            .ok_or(Fault::InvalidAggregateLayout)?,
                        self.heap.scalars(value)?,
                    )
                };
                if edges.len() != usize::from(shape.has_root()) || fields.len() != shape.width() {
                    return Err(invalid);
                }
                return GroupValue::read(shape, fields, || edges[0]).ok_or(invalid);
            }
        };
        GroupValue::read(shape, words.as_slice(), || GcSlot::NULL).ok_or(invalid)
    }

    fn split_wide(&self, layout: WideEnum, value: GcSlot) -> Result<[u64; 2], Fault> {
        let mut inline = 0;
        // SAFETY: the verified argument or return value keeps this leaf
        // live, directly or via the shared outer variant's single edge.
        let (tag, edges, fields) = unsafe {
            (
                self.heap.layout_tag(value)?,
                self.heap.refs(value)?,
                self.heap.value_scalars(value, &mut inline)?,
            )
        };
        if !edges.is_empty() || fields.len() != usize::from(layout.has_payload(tag)) {
            return Err(Fault::InvalidAggregateLayout);
        }
        Ok([u64::from(tag), fields.first().copied().unwrap_or(0)])
    }
}
