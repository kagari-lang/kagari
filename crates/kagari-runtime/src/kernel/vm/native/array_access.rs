use crate::kernel::{
    native::binding::{NativeArray, NativeFault, NativeRef},
    scalar::Scalar,
};

use super::NativeCtx;

impl<'call> NativeCtx<'call, '_> {
    /// Read the length of an exact scalar array lent to this call.
    pub fn array_len<T: Scalar>(
        &self,
        array: &NativeRef<'call, NativeArray<T>>,
    ) -> Result<usize, NativeFault> {
        Ok(self.array_scalars(array)?.len())
    }

    /// Read one exact scalar without coercion or a heap borrow escaping the call.
    /// An index outside the array returns `None`.
    pub fn array_element<T: Scalar>(
        &self,
        array: &NativeRef<'call, NativeArray<T>>,
        index: usize,
    ) -> Result<Option<T>, NativeFault> {
        self.array_scalars(array)?
            .get(index)
            .map(|bits| T::decode(*bits).ok_or(NativeFault::InvalidScalar))
            .transpose()
    }

    fn array_scalars<T: Scalar>(
        &self,
        array: &NativeRef<'call, NativeArray<T>>,
    ) -> Result<&[u64], NativeFault> {
        let slot = self.execution.scratch.refs[array.index()];
        // SAFETY: link checked the exact scalar array type, and the outgoing
        // window remains rooted. The shared context borrow excludes collection.
        Ok(unsafe { self.execution.heap.scalars(slot) }?)
    }
}
