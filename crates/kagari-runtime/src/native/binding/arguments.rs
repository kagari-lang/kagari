//! Decode a verified outgoing window in source order, without holding a heap loan.

use std::marker::PhantomData;

use crate::{heap::storage::native::NativePayload, scalar::Scalar, vm::native::NativeCtx};

use super::{Managed, NativeFault, NativeRef};

/// Keep the original bases even after consuming a receiver: linked parameter
/// metadata uses the source ordinal, not the position within either bank.
pub(super) struct ArgumentCursor {
    bases: [usize; 2],
    next: [usize; 2],
}

impl ArgumentCursor {
    pub(super) fn new(bases: [usize; 2]) -> Self {
        Self { bases, next: bases }
    }

    pub(super) fn ordinal(&self) -> usize {
        (self.next[0] - self.bases[0]) + (self.next[1] - self.bases[1])
    }

    pub(super) fn next_reference(&mut self) -> usize {
        let index = self.next[0];
        self.next[0] += 1;
        index
    }

    pub(super) fn scalar_bits(&mut self, cx: &NativeCtx<'_, '_>) -> u64 {
        let index = self.next[1];
        self.next[1] += 1;
        cx.scalar_at(index)
    }

    pub(super) fn scalar<T: Scalar>(&mut self, cx: &NativeCtx<'_, '_>) -> Result<T, NativeFault> {
        T::decode(self.scalar_bits(cx)).ok_or(NativeFault::InvalidScalar)
    }

    pub(super) fn reference<'call, T: ?Sized>(
        &mut self,
        _: &NativeCtx<'call, '_>,
    ) -> NativeRef<'call, T> {
        NativeRef {
            parameter: self.ordinal(),
            index: self.next_reference(),
            brand: PhantomData,
        }
    }

    pub(super) fn retain<T: NativePayload + Clone>(
        &mut self,
        cx: &mut NativeCtx<'_, '_>,
    ) -> Result<T, NativeFault> {
        let receiver = self.reference::<Managed<T>>(cx);
        // Only the cloned Rust snapshot survives a collecting conversion.
        Ok(cx.borrow(&receiver)?.clone())
    }
}

/// Typed tuple decoding keeps a shared context. Staged conversions instead
/// use the cursor directly so they can borrow the context between arguments.
pub(crate) struct Arguments<'view, 'call, 'vm> {
    cx: &'view NativeCtx<'call, 'vm>,
    cursor: ArgumentCursor,
}

impl<'view, 'call, 'vm> Arguments<'view, 'call, 'vm> {
    pub(super) fn new(cx: &'view NativeCtx<'call, 'vm>, bases: [usize; 2]) -> Self {
        Self {
            cx,
            cursor: ArgumentCursor::new(bases),
        }
    }

    pub(super) fn scalar<T: Scalar>(&mut self) -> Result<T, NativeFault> {
        self.cursor.scalar(self.cx)
    }

    pub(super) fn reference<T: ?Sized>(&mut self) -> NativeRef<'call, T> {
        self.cursor.reference(self.cx)
    }
}
