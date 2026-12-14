//! Built-in adapters for the authored Core and Alloc packages.
mod arrays;
mod character;
pub(super) mod identity;
mod numeric;
mod string;

use crate::{
    native::{
        binding::{NativeFault, NativeFn, typed},
        bundled::{Binding, CompactBinding, NativeModule},
    },
    vm::{Fault, native::NativeCtx},
};
use kagari_base::identity::ModuleIdentity;
use std::convert::Infallible;

pub(super) fn modules() -> impl Iterator<Item = (ModuleIdentity, NativeModule)> {
    type Populate = fn(&mut NativeModule);
    let owners: [(_, _, Populate); 7] = [
        ("kagari-alloc", "buffer", arrays::buffer),
        ("kagari-alloc", "string", string::register),
        ("kagari-core", "array", arrays::register),
        ("kagari-core", "char", character::register),
        ("kagari-core", "iter", |bindings| {
            bindings.function("fail_overflow", typed::<CounterOverflow>());
        }),
        ("kagari-core", "num", numeric::register),
        ("kagari-core", "task", task_bindings),
    ];
    owners.into_iter().map(|(package, path, populate)| {
        let mut bindings = NativeModule::new();
        populate(&mut bindings);
        (
            ModuleIdentity::new(package, [path]).expect("built-in adapter owner fits"),
            bindings,
        )
    })
}

struct CounterOverflow;

impl NativeFn for CounterOverflow {
    type Args = ();
    type Output = Infallible;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<Infallible, NativeFault> {
        Err(Fault::Overflow.into())
    }
}

fn task_bindings(bindings: &mut NativeModule) {
    bindings.extend([
        Binding::function("join", CompactBinding::task()),
        Binding::function("try_join", CompactBinding::task()),
        Binding::method("impl TaskScope", "spawn", CompactBinding::task()),
        Binding::method("impl<T> Task<T>", "cancel", CompactBinding::task()),
    ]);
}
