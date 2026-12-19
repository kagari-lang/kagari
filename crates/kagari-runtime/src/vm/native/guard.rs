//! Synchronous scopes for the sealed Alloc Guard methods. The Script frame,
//! not the short-lived Native argument window, owns the cleanup and its root.

#[cfg(test)]
mod tests;

use kagari_base::identity::DefinitionKind;
use kagari_bytecode::program::contract::Native;
use kagari_types::{scalar::BuiltinType, ty::TyKind};

use crate::{
    heap::GcSlot,
    native::binding::NativeFault,
    vm::{Execution, Fault},
};

#[derive(Debug, Copy, Clone)]
pub(crate) enum GuardOperation {
    Probe,
    Exclusive,
    Leave,
}

impl GuardOperation {
    pub(crate) fn matches(self, import: &Native) -> bool {
        let [receiver] = import.signature.params.as_slice() else {
            return false;
        };
        let TyKind::Struct(owner) = receiver.kind() else {
            return false;
        };
        let id = &import.instance.declaration;
        let name = match self {
            Self::Probe => "probe",
            Self::Exclusive => "exclusive",
            Self::Leave => "leave",
        };
        id.module().package().as_str() == "kagari-alloc"
            && id.module().path_len() == 1
            && id.module().segment(0) == Some("buffer")
            && id.kind() == Some(DefinitionKind::Method)
            && id.name() == Some(name)
            && id.depth() == 2
            && id.occurrence() == Some(0)
            && id.parent().is_some_and(|p| {
                p.kind() == Some(DefinitionKind::Impl) && p.occurrence() == Some(1)
            })
            && owner.declaration.module() == id.module()
            && owner.declaration.depth() == 1
            && owner.declaration.name() == Some("Guard")
            && owner.declaration.occurrence() == Some(0)
            && owner.arguments.is_empty()
            && owner.associated_types.is_empty()
            && matches!(
                import.signature.result.kind(),
                TyKind::Builtin(BuiltinType::Unit)
            )
    }
}

pub(in crate::vm) struct GuardScope {
    depth: usize,
    root: usize,
    previous: u64,
}

fn conflict() -> Fault {
    NativeFault::Failed("collection access conflict").into()
}

impl Execution<'_> {
    /// `owner` is the linked Guard receiver in the live outgoing bank. Dispatch
    /// directly, outside any Native temporary-root scope: this root outlives
    /// the handoff. Nested providers and Script callbacks use suffixes above it.
    pub(super) fn guard_operation(
        &mut self,
        owner: GcSlot,
        operation: GuardOperation,
    ) -> Result<(), Fault> {
        self.guard_at(owner, operation, self.scratch.frames.len())
    }

    /// A miss cannot change either allocation or a Guard word. Growth and
    /// resource failures belong to the original Native call at its own PC.
    pub(in crate::vm) fn try_guard_leaf(
        &mut self,
        owner: GcSlot,
        operation: GuardOperation,
        pending: usize,
    ) -> Option<()> {
        if self.scratch.reentry_failure.is_some()
            || (!matches!(operation, GuardOperation::Leave)
                && (self.scratch.guards.len() == self.scratch.guards.capacity()
                    || !self.heap.has_scoped_slot()))
        {
            return None;
        }
        let depth = self.scratch.frames.len().checked_add(pending)?;
        self.guard_at(owner, operation, depth).ok()
    }

    fn guard_at(
        &mut self,
        owner: GcSlot,
        operation: GuardOperation,
        depth: usize,
    ) -> Result<(), Fault> {
        if depth <= self.scratch.reentry_floor {
            return Err(Fault::InvalidEntry);
        }
        if matches!(operation, GuardOperation::Leave) {
            return self.leave_guard(owner, depth);
        }
        // SAFETY: the sealed signature and layout prove a live ordinary Script
        // object with one private u64. No borrow crosses a call or safepoint.
        let &[previous] = unsafe { self.heap.scalars(owner) }? else {
            return Err(Fault::InvalidAggregateLayout);
        };
        let next = match operation {
            GuardOperation::Probe if previous < u64::MAX - 1 => previous + 1,
            GuardOperation::Exclusive if previous == 0 => u64::MAX,
            _ => return Err(conflict()),
        };
        self.scratch.reserve_guard(self.limits.max_stack_bytes)?;
        let root = self.heap.scoped_reserve(1)?;
        // SAFETY: the outgoing bank still roots the receiver. Publish the new
        // root before the state change; no fallible growth follows the write.
        unsafe { self.heap.scoped_set(root, owner) };
        // SAFETY: the same rooted, mutable object owns scalar zero.
        if let Err(error) = unsafe { self.heap.set_scalar(owner, 0, next) } {
            self.heap.scoped_truncate(root);
            return Err(error.into());
        }
        self.scratch.guards.push(GuardScope {
            depth,
            root,
            previous,
        });
        if let Some(frame) = self.scratch.frames.get_mut(depth - 1) {
            frame.set_guarded(true);
        }
        Ok(())
    }

    fn leave_guard(&mut self, owner: GcSlot, depth: usize) -> Result<(), Fault> {
        let guards = &mut self.scratch.guards;
        let index = guards
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, scope)| scope.depth == depth)
            .find(|(_, scope)| self.heap.scoped_slot(scope.root) == owner)
            .map(|(i, _)| i)
            .ok_or_else(conflict)?;
        let scope = &guards[index];
        // SAFETY: this frame still holds the receiver's scoped root.
        unsafe { self.heap.set_scalar(owner, 0, scope.previous) }?;
        let mut root = guards.remove(index).root;
        // Distinct owners in one frame may be released out of order. Their
        // roots are adjacent; preserve nested probe order when closing a gap.
        for later in &mut guards[index..] {
            debug_assert_eq!(later.root, root + 1);
            let slot = self.heap.scoped_slot(later.root);
            // SAFETY: the source root is still live and there is no collection.
            unsafe { self.heap.scoped_set(root, slot) };
            later.root = root;
            root += 1;
        }
        self.heap.scoped_truncate(root);
        if guards.last().is_none_or(|scope| scope.depth != depth)
            && let Some(frame) = self.scratch.frames.get_mut(depth - 1)
        {
            frame.set_guarded(false);
        }
        Ok(())
    }

    /// A collecting call, reentry or fault materializes every pending frame.
    /// Active scopes already own their roots and logical frame depths.
    pub(in crate::vm) fn publish_guards(&mut self, floor: usize) {
        for scope in self.scratch.guards.iter().rev() {
            if scope.depth <= floor {
                break;
            }
            self.scratch.frames[scope.depth - 1].set_guarded(true);
        }
    }

    /// Retire only exiting frames, before their roots or frame indices can be
    /// reused. Neither cancellation nor heap quarantine can skip restoration.
    pub(in crate::vm) fn release_guards_above(&mut self, floor: usize) {
        while let Some(scope) = self.scratch.guards.last()
            && scope.depth > floor
        {
            let owner = self.heap.scoped_slot(scope.root);
            // SAFETY: acquisition proved this write and kept the object rooted.
            // The layout cannot change and this operation cannot collect.
            unsafe { self.heap.set_scalar(owner, 0, scope.previous) }
                .expect("rooted Guard retains its writable state word");
            self.heap.scoped_truncate(scope.root);
            self.scratch.guards.pop();
        }
    }
}
