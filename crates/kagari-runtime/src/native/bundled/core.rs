//! Built-in adapters for the authored Core and Alloc packages.
mod arrays;
mod character;
mod format;
pub(super) mod identity;
mod numeric;
mod string;

use crate::{
    native::{
        binding::{NativeFault, NativeFn, NativeRef, typed},
        bundled::{Binding, CompactBinding, NativeModule},
    },
    vm::{Fault, native::NativeCtx},
};
use kagari_base::identity::ModuleIdentity;
use std::convert::Infallible;

pub(super) fn modules() -> impl Iterator<Item = (ModuleIdentity, NativeModule)> {
    type Populate = fn(&mut NativeModule);
    let owners: [(_, _, Populate); 11] = [
        ("kagari-alloc", "buffer", arrays::buffer),
        ("kagari-alloc", "string", string::register),
        ("kagari-core", "array", arrays::register),
        ("kagari-core", "char", character::register),
        ("kagari-core", "fmt", format::register),
        ("kagari-core", "iter", |bindings| {
            bindings.function("fail_overflow", typed::<CounterOverflow>());
        }),
        ("kagari-core", "num", numeric::register),
        ("kagari-core", "option", extraction),
        ("kagari-core", "result", extraction),
        ("kagari-core", "panic", |bindings| {
            bindings.function("panic", typed::<Panic>());
            bindings.function("failed_assertion", typed::<AssertionFailed>());
        }),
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

fn extraction(bindings: &mut NativeModule) {
    bindings.function("wrong_variant", typed::<WrongVariant>());
}

// Keep the failure kind in the binding. No untrusted discriminant crosses
// the boundary and the Rust result certifies each diverging declaration.
macro_rules! failure {
    ($adapter:ident, $variant:ident) => {
        struct $adapter;

        impl NativeFn for $adapter {
            type Args = (&'static str,);
            type Output = Infallible;

            fn call<'call>(
                cx: &mut NativeCtx<'call, '_>,
                (message,): (NativeRef<'call, str>,),
            ) -> Result<Infallible, NativeFault> {
                let text = cx.string(&message)?;
                let end = text.floor_char_boundary(4096);
                Err(cx.script_failure(Fault::$variant(text[..end].into())))
            }
        }
    };
}

failure!(Panic, ScriptPanic);
failure!(AssertionFailed, AssertionFailed);
failure!(WrongVariant, WrongVariant);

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
