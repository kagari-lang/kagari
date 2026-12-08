//! Application-owned provider for the remaining v1 installation tests.

use kagari_gc::{
    error::GcError,
    object::{Edge, GcObject, ObjectCharge},
    scan::{EdgeVisitor, ScanBudget, ScanKind, ScanStatus},
};
use kagari_runtime::{
    error::RuntimeError,
    native::{
        binding::{Codec, NativeBinding, NativeResult},
        callable::{CallableHandle, StoredCallable},
        context::NativeCall,
        storage::NativeStorage,
        views::ValueHandle,
    },
    value::{carriers::StoredValue, view::ValueView},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub fn fill<'call>(
    cx: &mut NativeCall<'call>,
    count: usize,
    callback: CallableHandle<'call>,
) -> NativeResult<ValueView<'call>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| RuntimeError::resource_limit("callback output capacity"))?;
    for index in 0..count {
        let value = callback.call_values(cx, &[ValueView::from(index as u64)])?;
        values.push(value);
        cx.collect_garbage()?;
    }
    cx.allocate_array(cx.result_type_parameter(0)?, &values)
}

#[derive(Debug)]
struct Handler {
    value: StoredValue,
    callback: Edge<StoredCallable>,
    drops: Arc<AtomicUsize>,
}

// SAFETY: construction imports both initialized fields into this provider. The
// fields never change; pending positions are retried before advancement. Drop
// touches only the external probe and never reads a managed peer.
unsafe impl GcObject for Handler {
    type ScanState = usize;
    const SCAN_KIND: ScanKind = ScanKind::Resumable;

    fn begin_scan(&self) -> usize {
        0
    }

    fn scan(
        &self,
        next: &mut usize,
        budget: &mut ScanBudget,
        visitor: &mut EdgeVisitor<'_>,
    ) -> Result<ScanStatus, GcError> {
        while *next < 2 {
            if !budget.take(1) {
                return Ok(ScanStatus::Pending);
            }
            // SAFETY: this admitted provider owns both initialized fields.
            let status = unsafe {
                if *next == 0 {
                    self.value.scan(budget, visitor)?
                } else {
                    visitor.try_visit_stored(&self.callback, budget)?
                }
            };
            if status == ScanStatus::Pending {
                return Ok(status);
            }
            *next += 1;
        }
        Ok(ScanStatus::Complete)
    }

    fn charge(&self) -> ObjectCharge {
        ObjectCharge { units: 2, bytes: 0 }
    }
}

pub fn apply<'call>(
    cx: &mut NativeCall<'call>,
    receiver: ValueHandle<'call>,
) -> NativeResult<ValueView<'call>> {
    let receiver = receiver.value(cx)?;
    let value = cx.value_payload::<Handler>(&receiver, |scope, handler| {
        StoredValue::get_field(scope, handler, |handler| Some(&handler.value))
    })?;
    let callback = cx
        .callable_payload::<Handler>(&receiver, |scope, handler| {
            scope.follow(handler, |handler| Some(&handler.callback))
        })?
        .ok_or_else(|| RuntimeError::module_validation("missing stored callback"))?;
    cx.collect_garbage()?;
    callback.call_values(cx, &[value])
}

impl Drop for Handler {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn handler_storage() -> NativeStorage {
    NativeStorage::payload::<Handler>()
}

pub fn hold_binding(drops: Arc<AtomicUsize>) -> NativeBinding {
    NativeBinding::new([Codec::Value, Codec::Callable], Codec::Value, move |cx| {
        let value = cx.argument(0)?;
        let callback = cx.callable(1)?;
        let drops = drops.clone();
        cx.allocate_result_with(&[], |native| {
            let value = native.value(&value)?;
            let callback = callback.store(native)?;
            // SAFETY: same-brand admitted fields belong only to the returned
            // Handler, which scans both completely and reads no peers on Drop.
            unsafe {
                native.scope().alloc_with(|mut init| {
                    Ok(Handler {
                        value: StoredValue::initialize(&mut init, value)?,
                        callback: init.edge_scoped(callback)?,
                        drops,
                    })
                })
            }
        })
    })
}
