//! Sealed Core array access and Alloc buffer operations.

use std::convert::Infallible;

use kagari_exec::declarations::native::BufferMethod;

use crate::{
    native::{
        array::ArrayOperation,
        binding::{NativeFault, NativeFn, typed},
        bundled::{Binding, NativeModule, StorageBinding},
    },
    vm::native::{NativeCtx, guard::GuardOperation},
};

pub(super) fn register(bindings: &mut NativeModule) {
    bindings.extend([
        Binding::method("impl<T> [T]", "len", ArrayOperation::Length),
        Binding::method("impl<T> Index<u64> for [T]", "index", ArrayOperation::Index),
    ]);
}

pub(super) fn buffer(bindings: &mut NativeModule) {
    bindings.storage(StorageBinding::buffer());
    for (name, operation) in [
        ("new", BufferMethod::New),
        ("capacity", BufferMethod::Capacity),
        ("read", BufferMethod::Read),
        ("to_array", BufferMethod::ToArray),
        ("write", BufferMethod::Write),
        ("copy", BufferMethod::Copy),
        ("release", BufferMethod::Release),
        ("swap", BufferMethod::Swap),
        ("shift_right", BufferMethod::ShiftRight),
        ("shift_left", BufferMethod::ShiftLeft),
    ] {
        bindings.method("impl<T> Buffer<T>", name, operation);
    }
    bindings.method("impl Guard", "probe", GuardOperation::Probe);
    bindings.method("impl Guard", "exclusive", GuardOperation::Exclusive);
    bindings.method("impl Guard", "leave", GuardOperation::Leave);
    bindings.function("fail_access", typed::<Access>());
    bindings.function("fail_bounds", typed::<Bounds>());
    bindings.function("fail_revision", typed::<Revision>());
}

macro_rules! trap {
    ($name:ident, $message:literal) => {
        struct $name;

        impl NativeFn for $name {
            type Args = ();
            type Output = Infallible;

            fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<Infallible, NativeFault> {
                Err(NativeFault::Failed($message))
            }
        }
    };
}

trap!(Access, "collection access conflict");
trap!(Bounds, "collection index out of bounds");
trap!(Revision, "collection changed during iteration");
