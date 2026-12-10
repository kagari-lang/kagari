//! Built-in adapters for the authored Core and Alloc packages.
mod arrays;
mod character;
pub(super) mod identity;
mod numeric;
mod string;

use crate::native::bundled::{Binding, CompactBinding};
use kagari_base::identity::ModuleIdentity;

pub(super) fn bindings() -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    type Populate = fn(&mut Vec<Binding>);
    let owners: [(_, _, Populate); 5] = [
        ("kagari-alloc", "string", string::source_bindings),
        ("kagari-core", "array", arrays::source_bindings),
        ("kagari-core", "char", character::source_bindings),
        ("kagari-core", "num", numeric::source_bindings),
        ("kagari-core", "task", task_bindings),
    ];
    owners.into_iter().map(|(package, path, populate)| {
        let mut bindings = Vec::new();
        populate(&mut bindings);
        (
            ModuleIdentity::new(package, [path]).expect("built-in adapter owner fits"),
            bindings,
        )
    })
}

fn task_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        Binding::function("join", CompactBinding::task()),
        Binding::function("try_join", CompactBinding::task()),
        Binding::method("impl TaskScope", "spawn", CompactBinding::task()),
        Binding::method("impl<T> Task<T>", "cancel", CompactBinding::task()),
    ]);
}
