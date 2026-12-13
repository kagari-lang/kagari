//! Built-in adapters for the authored Core and Alloc packages.
mod arrays;
mod character;
pub(super) mod identity;
mod numeric;
mod string;

use crate::native::bundled::{Binding, CompactBinding, NativeModule};
use kagari_base::identity::ModuleIdentity;

pub(super) fn modules() -> impl Iterator<Item = (ModuleIdentity, NativeModule)> {
    type Populate = fn(&mut NativeModule);
    let owners: [(_, _, Populate); 6] = [
        ("kagari-alloc", "buffer", arrays::buffer),
        ("kagari-alloc", "string", string::register),
        ("kagari-core", "array", arrays::register),
        ("kagari-core", "char", character::register),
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

fn task_bindings(bindings: &mut NativeModule) {
    bindings.extend([
        Binding::function("join", CompactBinding::task()),
        Binding::function("try_join", CompactBinding::task()),
        Binding::method("impl TaskScope", "spawn", CompactBinding::task()),
        Binding::method("impl<T> Task<T>", "cancel", CompactBinding::task()),
    ]);
}
