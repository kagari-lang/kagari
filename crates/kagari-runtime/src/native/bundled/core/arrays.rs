//! Sealed Core array access and Alloc buffer operations.

use kagari_exec::declarations::native::BufferMethod;

use crate::{
    native::{
        array::ArrayOperation,
        binding::Operation,
        bundled::{Binding, NativeModule, StorageBinding},
    },
    vm::native::guard::GuardOperation,
};

pub(super) fn register(bindings: &mut NativeModule) {
    bindings.extend([
        Binding::function("from_fn", ArrayOperation::FromFn),
        Binding::method("impl<T> [T]", "len", ArrayOperation::Length),
        Binding::method("impl<T> [T]", "fill", ArrayOperation::Fill),
        Binding::method("impl<T> [T]", "copy", ArrayOperation::Copy),
        Binding::method("impl<T> [T]", "copy_from", ArrayOperation::CopyFrom),
        Binding::method("impl<T> [T]", "copy_within", ArrayOperation::CopyWithin),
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
        ("fill", BufferMethod::Fill),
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
    for (name, message) in [
        ("fail_access", "collection access conflict"),
        ("fail_bounds", "collection index out of bounds"),
        ("fail_revision", "collection changed during iteration"),
    ] {
        bindings.function(name, Operation::failure(message));
    }
}
