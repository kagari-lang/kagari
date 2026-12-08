//! Built-in adapters for the authored core and alloc packages.
mod arrays;
mod character;
mod enumerations;
pub(super) mod identity;
mod numeric;
mod string;
mod tasks;

use crate::{
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding, NativeResult},
        bundled::{Binding, CompactBinding},
        context::NativeCall,
    },
    value::view::ValueView,
};
use kagari_base::identity::ModuleIdentity;

type Entry = for<'call> fn(&mut NativeCall<'call>) -> NativeResult<ValueView<'call>>;

fn raw(arguments: usize, entry: Entry) -> PendingBinding {
    PendingBinding::implementation_send(NativeBinding::new(
        vec![Codec::Value; arguments],
        Codec::Value,
        entry,
    ))
}

pub(super) fn bindings() -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    type Populate = fn(&mut Vec<Binding>);
    let owners: [(_, _, Populate); 5] = [
        ("kagari-alloc", "string", string_bindings),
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

fn string_bindings(bindings: &mut Vec<Binding>) {
    string::source_bindings(bindings);
    string::source_default(bindings);
}

fn task_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend(
        [
            Binding::function("join", tasks::join_binding(false)),
            Binding::function("try_join", tasks::join_binding(true)),
            Binding::method("impl TaskScope", "spawn", tasks::spawn_binding()),
            Binding::method("impl<T> Task<T>", "cancel", tasks::cancel_binding()),
        ]
        .map(|binding| binding.with_compact(CompactBinding::task())),
    );
}
