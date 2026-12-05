//! Task storage, fluent methods and callbacks share the canonical core::task owner.
mod composition;
use crate::{
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::{Codec, NativeBinding, NativeResult},
        bundled::core::enumerations::value::{self as enums, EnumSymbols},
        context::NativeCall,
    },
    task::SpawnError,
    value::view::ValueView,
};

/// Return the deferred native binding for `TaskScope::spawn`.
pub(super) fn spawn_binding() -> PendingBinding {
    PendingBinding::implementation_with_send(spawn_callback)
}

/// Return the deferred native binding for `Task::cancel`.
pub(super) fn cancel_binding() -> PendingBinding {
    PendingBinding::implementation_send(NativeBinding::new([Codec::Value], Codec::Value, cancel))
}

/// Return the deferred native binding for `try_join` if fallible, or `join` otherwise.
pub(super) fn join_binding(fallible: bool) -> PendingBinding {
    composition::pending(fallible)
}

const SPAWN_ERROR_VARIANTS: &[&str] = &["ScopeClosed", "CapacityExceeded", "DispatchUnavailable"];

fn spawn_callback(preparation: &SealedPreparation<'_>) -> NativeResult<NativeBinding> {
    let symbols = EnumSymbols::new(
        preparation.catalog(),
        &[enums::RESULT, ("SpawnError", SPAWN_ERROR_VARIANTS)],
    )?;
    Ok(NativeBinding::new(
        vec![Codec::Value; 2],
        Codec::Value,
        move |cx| spawn(&symbols, cx),
    ))
}

fn spawn<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
) -> NativeResult<ValueView<'call>> {
    let scope = cx.argument(0)?;
    let factory = cx.argument(1)?;
    let result = cx.result_type_argument()?;
    match cx.spawn_task(&scope, &factory)? {
        Ok(task) => enums::allocate(symbols, cx, &result, "Result", "Ok", &[task]),
        Err(error) => {
            let ty = cx.type_parameter(&result, 1)?;
            let member = match error {
                SpawnError::ScopeClosed => "ScopeClosed",
                SpawnError::CapacityExceeded => "CapacityExceeded",
                SpawnError::DispatchUnavailable => "DispatchUnavailable",
            };
            let value = enums::allocate(symbols, cx, &ty, "SpawnError", member, &[])?;
            enums::allocate(symbols, cx, &result, "Result", "Err", &[value])
        }
    }
}

fn cancel<'call>(cx: &mut NativeCall<'call>) -> NativeResult<ValueView<'call>> {
    let task = cx.argument(0)?;
    cx.cancel_task(&task)?;
    Ok(ValueView::unit())
}
