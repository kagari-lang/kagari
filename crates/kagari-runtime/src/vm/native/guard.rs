//! The logical Script scope, not the Native argument window, owns each
//! sealed Alloc Guard and its root. A machine scope need not have a VM frame.

#[cfg(test)]
mod tests;

use std::num::NonZeroUsize;

use kagari_base::identity::DefinitionKind;
use kagari_bytecode::program::contract::Native;
use kagari_types::{scalar::BuiltinType, ty::TyKind};

use crate::{
    heap::GcSlot,
    native::binding::NativeFault,
    vm::{Execution, Fault, scratch::Scratch},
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

/// An index, not a borrow: the guard vector can move across a callback.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(in crate::vm) struct GuardFloor(usize);

impl Scratch {
    pub(in crate::vm) fn guard_mark(&self) -> GuardFloor {
        GuardFloor(self.guards.len())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::vm) enum GuardOwner {
    // Current pending calls already have a unique eventual VM depth.
    Vm(NonZeroUsize),
    Machine,
}

pub(in crate::vm) struct GuardScope {
    owner: GuardOwner,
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
        let depth = NonZeroUsize::new(self.scratch.frames.len()).ok_or(Fault::InvalidEntry)?;
        self.guard_at(
            owner,
            operation,
            GuardOwner::Vm(depth),
            self.scratch.guard_floor,
        )
    }

    /// Pending calls in the current ABI materialize as distinct VM frames.
    /// A private scope without that guarantee must use its own entry mark.
    pub(in crate::vm) fn try_guard_leaf(
        &mut self,
        owner: GcSlot,
        operation: GuardOperation,
        pending: usize,
    ) -> Option<()> {
        let depth = NonZeroUsize::new(self.scratch.frames.len().checked_add(pending)?)?;
        self.try_guard_at(
            owner,
            operation,
            GuardOwner::Vm(depth),
            self.scratch.guard_floor,
        )
    }

    /// A miss cannot change either allocation or a Guard word. Growth and
    /// resource failures belong to the original Native call at its own PC.
    pub(in crate::vm) fn try_guard_at(
        &mut self,
        owner: GcSlot,
        operation: GuardOperation,
        scope: GuardOwner,
        floor: GuardFloor,
    ) -> Option<()> {
        if self.scratch.reentry_failure.is_some()
            || (!matches!(operation, GuardOperation::Leave)
                && (self.scratch.guards.len() == self.scratch.guards.capacity()
                    || !self.heap.has_scoped_slot()))
        {
            return None;
        }
        self.guard_at(owner, operation, scope, floor).ok()
    }

    /// A private machine caller passes the guard count saved on logical entry,
    /// even for a leave-only scope. Equal marks are valid under strict nesting.
    pub(in crate::vm) fn guard_at(
        &mut self,
        owner: GcSlot,
        operation: GuardOperation,
        scope: GuardOwner,
        GuardFloor(floor): GuardFloor,
    ) -> Result<(), Fault> {
        let scratch = &self.scratch;
        if scratch.frames.len() <= scratch.reentry_floor
            || floor < scratch.guard_floor.0
            || floor > scratch.guards.len()
        {
            return Err(Fault::InvalidEntry);
        }
        if matches!(operation, GuardOperation::Leave) {
            return self.leave_guard(owner, scope, floor);
        }
        // A nested temporary may separate two scopes, but must never split
        // the adjacent run that an out-of-order leave will compact.
        if let Some(last) = scratch.guards[floor..].last()
            && (last.owner == scope && last.root + 1 != self.heap.scoped_base()
                || scope == GuardOwner::Machine && last.owner != scope)
        {
            return Err(Fault::InvalidEntry);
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
        // SAFETY: the caller still roots the receiver. Publish the new
        // root before the state change; no fallible growth follows the write.
        unsafe { self.heap.scoped_set(root, owner) };
        // SAFETY: the same rooted, mutable object owns scalar zero.
        if let Err(error) = unsafe { self.heap.set_scalar(owner, 0, next) } {
            self.heap.scoped_truncate(root);
            return Err(error.into());
        }
        self.scratch.guards.push(GuardScope {
            owner: scope,
            root,
            previous,
        });
        if let GuardOwner::Vm(depth) = scope
            && let Some(frame) = self.scratch.frames.get_mut(depth.get() - 1)
        {
            frame.set_guarded(true);
        }
        Ok(())
    }

    fn leave_guard(&mut self, owner: GcSlot, scope: GuardOwner, floor: usize) -> Result<(), Fault> {
        let guards = &mut self.scratch.guards;
        let mut end = self.heap.scoped_base();
        let mut index = guards.len();
        loop {
            if index == floor || guards[index - 1].owner != scope {
                return Err(conflict());
            }
            index -= 1;
            let record = &guards[index];
            // Check the entire suffix we would move before changing the word.
            // A live temporary must first transfer to a separate rooted home.
            if record.root + 1 != end {
                return Err(Fault::InvalidEntry);
            }
            end = record.root;
            if self.heap.scoped_slot(record.root) == owner {
                break;
            }
        }
        // SAFETY: this scope still holds the receiver's scoped root.
        unsafe { self.heap.set_scalar(owner, 0, guards[index].previous) }?;
        let mut root = guards.remove(index).root;
        // Distinct receivers in one scope may be released out of order. Their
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
        if let GuardOwner::Vm(depth) = scope
            && guards[floor..]
                .last()
                .is_none_or(|last| last.owner != scope)
            && let Some(frame) = self.scratch.frames.get_mut(depth.get() - 1)
        {
            frame.set_guarded(false);
        }
        Ok(())
    }

    /// A collecting call, reentry or fault materializes every pending frame.
    /// Active scopes already own their roots and logical frame depths.
    pub(in crate::vm) fn publish_guards(&mut self, published: usize) {
        for scope in self.scratch.guards[self.scratch.guard_floor.0..]
            .iter()
            .rev()
        {
            let GuardOwner::Vm(depth) = scope.owner else {
                break;
            };
            if depth.get() <= published {
                break;
            }
            self.scratch.frames[depth.get() - 1].set_guarded(true);
        }
    }

    pub(in crate::vm) fn release_frame_guards(&mut self) {
        let depth = NonZeroUsize::new(self.scratch.frames.len()).expect("returning frame");
        while let Some(last) = self.scratch.guards[self.scratch.guard_floor.0..].last()
            && last.owner == GuardOwner::Vm(depth)
        {
            self.restore_guard();
        }
    }

    pub(in crate::vm) fn release_drive_guards(&mut self) {
        self.release_guards_to(self.scratch.guard_floor);
    }

    /// Restore a logical scope before return, tail replacement or unwind.
    /// Never depend on a running JIT helper, cancellation or heap admission.
    pub(in crate::vm) fn release_guards_to(&mut self, floor: GuardFloor) {
        let floor = floor.0.max(self.scratch.guard_floor.0);
        while self.scratch.guards.len() > floor {
            self.restore_guard();
        }
    }

    fn restore_guard(&mut self) {
        let scope = self.scratch.guards.last().expect("live Guard");
        assert_eq!(
            scope.root + 1,
            self.heap.scoped_base(),
            "live temporary above Guard"
        );
        let owner = self.heap.scoped_slot(scope.root);
        // SAFETY: acquisition proved this write and kept the object rooted.
        // The layout cannot change and this operation cannot collect.
        unsafe { self.heap.set_scalar(owner, 0, scope.previous) }
            .expect("rooted Guard retains its writable state word");
        self.heap.scoped_truncate(scope.root);
        self.scratch.guards.pop();
    }
}
