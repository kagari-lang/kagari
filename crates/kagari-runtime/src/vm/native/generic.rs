//! Checked values, scopes and dispatch for open-generic Native providers.

use std::{
    any::TypeId,
    cell::{Cell, RefCell},
    iter::successors,
    marker::PhantomData,
    slice,
    sync::atomic::{AtomicU64, Ordering},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::SlotBank;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    code::aggregate::NativeOptionLayout,
    heap::{
        GcError, GcSlot,
        storage::native::lanes::{LaneError, LaneGuard, LaneValue},
        string_scratch::StringScratch,
    },
    native::{
        binding::{
            NativeFault, PreparedCallback, PreparedNativeCall, PreparedNativeResult,
            PreparedRefResult,
            storage::{NativeStorageFault, PreparedStorage},
        },
        generic::{
            PreparedGenericCall, PreparedGenericResult, PreparedPair, PreparedParameter,
            PreparedValue,
        },
        payload::NativeData,
    },
    scalar::Scalar,
    vm::{Execution, Fault, Returned, call::CallHandoff, poll_heap, valid_scalar},
};

mod arrays;
mod builder;
pub(crate) mod callbacks;
pub(crate) mod cursor;
mod indexed;
pub(crate) mod lanes;
pub(crate) mod nominal;
mod scratch;
mod strings;

#[cfg(test)]
mod tests;

type Brand<'scope> = PhantomData<fn(&'scope ()) -> &'scope ()>;

/// An exact script value belonging to a live generic Native scope.
/// References stay rooted until their scope ends; no heap slot is exposed.
#[derive(Clone, Copy)]
pub struct GenericValue<'scope> {
    data: ValueData,
    scope: u64,
    brand: Brand<'scope>,
}

#[derive(Clone, Copy)]
struct ValueData {
    token: u32,
    carrier: LaneValue,
}

/// The checked result of a generic Native provider.
pub enum GenericOutput<'scope> {
    /// A direct value (including Unit).
    Value(GenericValue<'scope>),
    /// A value wrapped in the linked Core Option layout.
    Option(Option<GenericValue<'scope>>),
    /// An ordered pair wrapped in the linked Core Option layout.
    OptionPair(Option<[GenericValue<'scope>; 2]>),
}

/// The checked, call-local interface for a linked generic Native provider.
/// It owns no lasting roots and never exposes raw VM carriers or Heap loans.
pub struct GenericCtx<'scope, 'vm> {
    execution: &'scope mut Execution<'vm>,
    prepared: &'scope PreparedGenericCall,
    selected: &'scope [PreparedCallback],
    bases: [usize; 2],
    scope: Scope<'scope>,
    cursor: Option<&'scope mut Option<cursor::CursorAdvance>>,
}

struct Scope<'scope> {
    id: u64,
    parent: Option<&'scope Scope<'scope>>,
    guard: Option<(GcSlot, &'scope LaneGuard)>,
    indices: Option<&'scope [Cell<usize>]>,
    string: Option<&'scope RefCell<StringScratch>>,
}

impl<'scope> Scope<'scope> {
    fn new(
        parent: Option<&'scope Self>,
        guard: Option<(GcSlot, &'scope LaneGuard)>,
    ) -> Result<Self, NativeFault> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| NativeFault::Failed("generic Native scope identities exhausted"))?;
        Ok(Self {
            id,
            parent,
            guard,
            indices: None,
            string: None,
        })
    }

    fn active(&self, id: u64) -> bool {
        self.ancestors().any(|scope| scope.id == id)
    }

    fn guard(&self, owner: GcSlot) -> Option<&LaneGuard> {
        self.ancestors()
            .filter_map(|scope| scope.guard)
            .find_map(|(slot, guard)| (slot == owner).then_some(guard))
    }

    fn ancestors(&self) -> impl Iterator<Item = &Self> {
        successors(Some(self), |scope| scope.parent)
    }
}

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// The cancellation token for explicit provider-controlled operations.
    /// Use [`Self::check_cancel`] for automatic checks in long Rust loops.
    pub fn cancel(&self) -> &CancellationToken {
        self.execution.cancel
    }

    /// Preserve an observed callback failure, then check automatic cancellation
    /// without collecting or reentering the VM.
    pub fn check_cancel(&self) -> Result<(), NativeFault> {
        self.execution.check_reentry_failure()?;
        self.execution.check_cancel().map_err(Into::into)
    }

    /// Fetch a checked argument by its zero-based position in the declaration.
    pub fn arg(&mut self, index: usize) -> Result<GenericValue<'scope>, NativeFault> {
        let param = self.parameter(index)?;
        let expected = &param.value;
        // Entry has already validated every argument. A retained reference must
        // still be protected before outgoing slots are cleared.
        let carrier = match expected.bank {
            SlotBank::Ref => {
                let slot = self.execution.scratch.refs[self.bases[0] + param.offset];
                let mut root = PendingRoot::new(self.execution, true)?;
                root.set(slot);
                LaneValue::Ref(root.keep())
            }
            SlotBank::Scalar if is_unit(&expected.ty) => LaneValue::Unit,
            SlotBank::Scalar => {
                LaneValue::Scalar(self.execution.scratch.scalars[self.bases[1] + param.offset])
            }
        };
        Ok(self.mint(ValueData {
            carrier,
            token: expected.token,
        }))
    }

    fn parameter(&self, index: usize) -> Result<&'scope PreparedParameter, NativeFault> {
        self.prepared
            .params
            .get(index)
            .ok_or(GcError::InvalidIndex.into())
    }

    /// Read an exact scalar argument directly from its checked bank coordinate.
    /// Fails for an absent argument or a different declared scalar type.
    pub fn scalar_arg<T: Scalar>(&self, index: usize) -> Result<T, NativeFault> {
        self.execution.check_reentry_failure()?;
        let param = self.parameter(index)?;
        if !matches!(param.value.ty.kind(), TyKind::Builtin(builtin) if *builtin == T::TYPE) {
            return Err(type_mismatch());
        }
        T::decode(self.execution.scratch.scalars[self.bases[1] + param.offset])
            .ok_or(NativeFault::InvalidScalar)
    }

    fn storage(&self, value: &GenericValue<'_>) -> Result<&'scope PreparedStorage, NativeFault> {
        self.carrier(value)?;
        self.execution
            .image
            .native_storage()
            .storage_for(value.data.token)
            .ok_or(NativeStorageFault::Mismatch.into())
    }

    /// Encode an exact Rust scalar whose type is prepared in the active image.
    pub fn scalar<T: Scalar>(&self, value: T) -> Result<GenericValue<'scope>, NativeFault> {
        let token = self.scalar_token::<T>()?;
        let carrier = if T::TYPE == BuiltinType::Unit {
            LaneValue::Unit
        } else {
            LaneValue::Scalar(value.encode())
        };
        Ok(self.mint(ValueData { token, carrier }))
    }

    /// Decode only the exact requested scalar type; no numeric conversions occur.
    pub fn read_scalar<T: Scalar>(&self, value: &GenericValue<'_>) -> Result<T, NativeFault> {
        let bits = match self.checked(value, self.scalar_token::<T>()?)? {
            LaneValue::Unit => 0,
            LaneValue::Scalar(bits) => bits,
            LaneValue::Ref(_) => return Err(type_mismatch()),
        };
        T::decode(bits).ok_or(NativeFault::InvalidScalar)
    }

    fn scalar_token<T: Scalar>(&self) -> Result<u32, NativeFault> {
        self.execution
            .image
            .native_storage()
            .builtin_token(T::TYPE)
            .ok_or_else(type_mismatch)
    }

    /// Borrow a value from this scope or an active ancestor under this scope's
    /// brand, without adding a root. Useful for passing ancestor and local
    /// values together to a checked callback.
    pub fn reborrow(&self, value: &GenericValue<'_>) -> Result<GenericValue<'scope>, NativeFault> {
        self.carrier(value)?;
        Ok(self.mint(value.data))
    }

    /// Run with a fresh root suffix. Ancestor values may be used, but newly
    /// minted values cannot leave this scope. Use this around loop iterations.
    ///
    /// ```compile_fail
    /// use kagari_runtime::compact::{GenericCtx, GenericValue, NativeFault};
    ///
    /// fn leak<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericValue<'call>, NativeFault> {
    ///     cx.with_temp_scope(|inner| inner.arg(0))
    /// }
    /// ```
    pub fn with_temp_scope<R>(
        &mut self,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        let scope = Scope::new(Some(&self.scope), None)?;
        Self::run_temp_scope(
            self.execution,
            self.prepared,
            self.selected,
            self.bases,
            scope,
            run,
        )
    }

    fn run_temp_scope<R>(
        execution: &mut Execution<'vm>,
        prepared: &PreparedGenericCall,
        selected: &[PreparedCallback],
        bases: [usize; 2],
        scope: Scope<'_>,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        execution.with_temp_roots(|execution| {
            run(&mut GenericCtx {
                execution,
                prepared,
                selected,
                bases,
                scope,
                cursor: None,
            })
        })
    }

    /// Run in a fresh scope and promote at most one value into this scope.
    /// A reference is published before the child roots are released.
    pub fn with_temp_value(
        &mut self,
        run: impl for<'inner> FnOnce(
            &mut GenericCtx<'inner, 'vm>,
        ) -> Result<Option<GenericValue<'inner>>, NativeFault>,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let scope = Scope::new(Some(&self.scope), None)?;
        let (prepared, selected, bases) = (self.prepared, self.selected, self.bases);
        let mut root = PendingRoot::new(self.execution, true)?;
        let dst = root.index.expect("parent transfer slot reserved");
        let data = root.execution.with_temp_roots(|execution| {
            let mut child = GenericCtx {
                execution,
                prepared,
                selected,
                bases,
                scope,
                cursor: None,
            };
            let Some(value) = run(&mut child)? else {
                return Ok(None);
            };
            let carrier = child.carrier(&value)?;
            let mut data = value.data;
            if let LaneValue::Ref(source) = carrier {
                let slot = child.execution.heap.scoped_slot(source);
                // SAFETY: both slots are active, and only the child's suffix is truncated.
                unsafe { child.execution.heap.scoped_set(dst, slot) };
                data.carrier = LaneValue::Ref(dst);
            }
            Ok::<_, NativeFault>(Some(data))
        })?;
        if data
            .as_ref()
            .is_some_and(|value| matches!(value.carrier, LaneValue::Ref(_)))
        {
            root.keep();
        }
        drop(root);
        Ok(data.map(|data| self.mint(data)))
    }

    /// Allocate empty lanes and edge-free metadata for the linked result
    /// application (or its `Some` payload). `T` must be its registered payload.
    pub fn alloc<T: NativeData>(&mut self, data: T) -> Result<GenericValue<'scope>, NativeFault> {
        self.execution.check_reentry_failure()?;
        let expected = self.prepared.result.single().ok_or(type_mismatch())?;
        self.alloc_prepared(expected, data)
    }

    fn alloc_prepared<T: NativeData>(
        &mut self,
        expected: &PreparedValue,
        data: T,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let storage = self
            .execution
            .image
            .native_storage()
            .storage_for(expected.token)
            .ok_or(NativeStorageFault::Mismatch)?;
        check_payload::<T>(storage)?;
        let mut root = PendingRoot::new(self.execution, true)?;
        let next = root
            .execution
            .heap
            .upcoming_lane_native_bytes::<T>(&storage.layouts)?;
        poll_allocation(root.execution, next)?;
        let slot = root
            .execution
            .heap
            .alloc_lane_native(storage.tag, data, &storage.layouts)?;
        let data = capture(&mut root, expected, Returned::Ref(slot))?;
        drop(root);
        Ok(self.mint(data))
    }

    fn mint(&self, data: ValueData) -> GenericValue<'scope> {
        GenericValue {
            data,
            scope: self.scope.id,
            brand: PhantomData,
        }
    }

    fn carrier(&self, value: &GenericValue<'_>) -> Result<LaneValue, NativeFault> {
        self.execution.check_reentry_failure()?;
        if !self.scope.active(value.scope) {
            return Err(NativeFault::Failed(
                "generic Native value is outside its scope",
            ));
        }
        Ok(value.data.carrier)
    }

    fn checked(&self, value: &GenericValue<'_>, token: u32) -> Result<LaneValue, NativeFault> {
        let carrier = self.carrier(value)?;
        if token != value.data.token {
            return Err(type_mismatch());
        }
        Ok(carrier)
    }

    fn checked_value(
        &self,
        value: &GenericValue<'_>,
        expected: &PreparedValue,
    ) -> Result<LaneValue, NativeFault> {
        let carrier = self.checked(value, expected.token)?;
        match carrier {
            LaneValue::Unit if is_unit(&expected.ty) => Ok(carrier),
            LaneValue::Scalar(bits)
                if !is_unit(&expected.ty) && valid_scalar(&expected.ty, bits) =>
            {
                Ok(carrier)
            }
            LaneValue::Ref(index) if expected.bank == SlotBank::Ref => {
                if self.execution.heap.scoped_slot(index).is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                Ok(carrier)
            }
            LaneValue::Scalar(_) => Err(NativeFault::InvalidScalar),
            _ => Err(type_mismatch()),
        }
    }

    fn materialize(
        &mut self,
        result: PreparedNativeResult,
        value: GenericOutput<'scope>,
    ) -> Result<Returned, Fault> {
        let direct = |this: &Self, value: &GenericValue<'_>| -> Result<Returned, NativeFault> {
            let expected = this.prepared.result.single().ok_or(type_mismatch())?;
            Ok(match this.checked_value(value, expected)? {
                LaneValue::Unit => Returned::Unit,
                LaneValue::Scalar(bits) => Returned::Scalar(bits),
                LaneValue::Ref(index) => Returned::Ref(this.execution.heap.scoped_slot(index)),
            })
        };
        let result = match (result, value) {
            (PreparedNativeResult::Unit, GenericOutput::Value(value)) => {
                match direct(self, &value)? {
                    Returned::Unit => Returned::Unit,
                    _ => return Err(type_mismatch().into()),
                }
            }
            (PreparedNativeResult::Scalar, GenericOutput::Value(value)) => {
                match direct(self, &value)? {
                    Returned::Scalar(bits) => Returned::Scalar(bits),
                    _ => return Err(type_mismatch().into()),
                }
            }
            (
                PreparedNativeResult::Ref {
                    encoding,
                    vtable: None,
                },
                value,
            ) => {
                let slot = match (encoding, value) {
                    (PreparedRefResult::Direct, GenericOutput::Value(value)) => {
                        let Returned::Ref(slot) = direct(self, &value)? else {
                            return Err(type_mismatch().into());
                        };
                        slot
                    }
                    (PreparedRefResult::Option(layout), GenericOutput::Option(value)) => {
                        if self.prepared.result.single().is_none() {
                            return Err(type_mismatch().into());
                        }
                        let payload = value
                            .as_ref()
                            .map(|value| direct(self, value))
                            .transpose()?;
                        materialize_option(self.execution, layout, payload)?
                    }
                    (PreparedRefResult::Option(layout), GenericOutput::OptionPair(values)) => {
                        let PreparedGenericResult::OptionPair(pair) = &self.prepared.result else {
                            return Err(type_mismatch().into());
                        };
                        let slot = self.materialize_pair_option(layout, pair, values)?;
                        self.execution.check_cancel()?;
                        slot
                    }
                    _ => return Err(type_mismatch().into()),
                };
                Returned::Ref(slot)
            }
            _ => return Err(type_mismatch().into()),
        };
        if let Returned::Ref(slot) = result {
            self.execution
                .check_parkable(slice::from_ref(&slot), false)?;
        }
        Ok(result)
    }

    fn materialize_pair_option(
        &mut self,
        layout: NativeOptionLayout,
        pair: &PreparedPair,
        values: Option<[GenericValue<'scope>; 2]>,
    ) -> Result<GcSlot, Fault> {
        let Some(values) = values else {
            return materialize_option(self.execution, layout, None);
        };
        let mut refs = [GcSlot::NULL; 2];
        let mut scalars = [0; 2];
        for ((value, expected), (bank, offset)) in
            values.iter().zip(&pair.fields).zip(pair.positions)
        {
            match (bank, self.checked_value(value, expected)?) {
                (SlotBank::Ref, LaneValue::Ref(index)) => {
                    refs[offset] = self.execution.heap.scoped_slot(index);
                }
                (SlotBank::Scalar, LaneValue::Scalar(bits)) => scalars[offset] = bits,
                (SlotBank::Scalar, LaneValue::Unit) => scalars[offset] = 0,
                _ => return Err(type_mismatch().into()),
            }
        }
        let [r, s] = pair.counts;
        let mut root = PendingRoot::new(self.execution, true)?;
        let upcoming = root.execution.heap.upcoming_tail_bytes(r, s)?;
        poll_allocation(root.execution, upcoming)?;
        // SAFETY: every reference came from a validated, active scoped root.
        // The tuple is rooted before the Option allocation can poll or collect.
        let tuple = unsafe { root.execution.heap.alloc_tuple(&refs[..r], &scalars[..s]) }?;
        root.set(tuple);
        materialize_option(root.execution, layout, Some(Returned::Ref(tuple)))
    }
}

impl Execution<'_> {
    pub(super) fn invoke_generic<R>(
        &mut self,
        linked: &PreparedNativeCall,
        prepared: &PreparedGenericCall,
        bases: [usize; 2],
        handoff: Option<CallHandoff>,
        publish: impl FnOnce(&mut Self, Returned) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let scope = match validate_arguments(self, &prepared.params, bases)
            .and_then(|()| Scope::new(None, None))
        {
            Ok(scope) => scope,
            Err(error) => {
                if let Some(handoff) = handoff {
                    handoff.restore(self.scratch);
                }
                return Err(error.into_fault());
            }
        };
        let mut progress = None;
        let mut cx = GenericCtx {
            cursor: Some(&mut progress),
            execution: self,
            prepared,
            selected: &linked.selected,
            bases,
            scope,
        };
        let output = prepared.invoke.call(&mut cx);
        cx.execution.finish_native(handoff)?;
        let output = output.map_err(NativeFault::into_fault)?;
        let returned = cx.materialize(linked.result, output)?;
        let published = publish(cx.execution, returned)?;
        // Publication only stages a frame value or a root; the caller cannot
        // observe it until this ingress succeeds. Finish all its checks first.
        cx.commit_string_cursor()?;
        Ok(published)
    }
}

fn validate_arguments(
    execution: &Execution<'_>,
    params: &[PreparedParameter],
    [r, s]: [usize; 2],
) -> Result<(), NativeFault> {
    for param in params {
        match param.value.bank {
            SlotBank::Ref => {
                if execution.scratch.refs[r + param.offset].is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
            }
            SlotBank::Scalar => {
                if !valid_scalar(&param.value.ty, execution.scratch.scalars[s + param.offset]) {
                    return Err(NativeFault::InvalidScalar);
                }
            }
        }
    }
    Ok(())
}

fn materialize_option(
    execution: &mut Execution<'_>,
    layout: NativeOptionLayout,
    payload: Option<Returned>,
) -> Result<GcSlot, Fault> {
    let (tag, reference, scalar) = match (layout.payload_bank, payload) {
        (_, None) => (layout.none, None, None),
        (SlotBank::Scalar, Some(Returned::Unit)) => (layout.some, None, Some(0)),
        (SlotBank::Scalar, Some(Returned::Scalar(bits))) => (layout.some, None, Some(bits)),
        (SlotBank::Ref, Some(Returned::Ref(slot))) => {
            execution.reject_host_storage(slice::from_ref(&slot))?;
            (layout.some, Some(slot), None)
        }
        _ => return Err(type_mismatch().into()),
    };
    let next = execution
        .heap
        .upcoming_tail_bytes(reference.as_slice().len(), scalar.as_slice().len())?;
    poll_allocation(execution, next)?;
    // SAFETY: the payload's scoped root remains live throughout materialization,
    // and allocation does not collect before the caller can publish the result.
    Ok(unsafe {
        execution
            .heap
            .alloc(tag, reference.as_slice(), scalar.as_slice())
    }?)
}

fn capture(
    root: &mut PendingRoot<'_, '_>,
    expected: &PreparedValue,
    returned: Returned,
) -> Result<ValueData, NativeFault> {
    let carrier = match returned {
        Returned::Unit | Returned::Scalar(0) if is_unit(&expected.ty) => LaneValue::Unit,
        Returned::Scalar(bits) if !is_unit(&expected.ty) && valid_scalar(&expected.ty, bits) => {
            LaneValue::Scalar(bits)
        }
        Returned::Ref(slot) if expected.bank == SlotBank::Ref && !slot.is_null() => {
            root.set(slot);
            LaneValue::Ref(root.keep())
        }
        Returned::Scalar(_) => return Err(NativeFault::InvalidScalar),
        _ => return Err(type_mismatch()),
    };
    Ok(ValueData {
        carrier,
        token: expected.token,
    })
}

fn is_unit(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit))
}

fn check_payload<T: NativeData>(storage: &PreparedStorage) -> Result<(), NativeFault> {
    if storage.payload != TypeId::of::<T>() {
        return Err(NativeStorageFault::Mismatch.into());
    }
    Ok(())
}

fn type_mismatch() -> NativeFault {
    NativeFault::Failed("generic Native value has the wrong exact type or output shape")
}

fn lane_fault(error: LaneError) -> NativeFault {
    match error {
        LaneError::Heap(error) => error.into(),
        LaneError::InvalidValue => NativeFault::Failed("invalid generic Native lane value"),
        LaneError::AccessConflict => {
            NativeFault::Failed("generic Native owner is guarded against this access")
        }
        LaneError::RevisionOverflow => {
            NativeFault::Failed("generic Native lane revision exhausted")
        }
        LaneError::Cancelled => Fault::Cancelled.into(),
    }
}

fn poll_allocation(execution: &mut Execution<'_>, upcoming: usize) -> Result<(), Fault> {
    // SAFETY: the running banks and scoped roots cover all live execution
    // values, and no payload or lane borrow is held across this poll.
    unsafe { poll_heap(execution.heap, &execution.scratch.refs, upcoming) }
}

/// One reserved suffix entry. Errors and unwinds do not leave empty entries
/// behind if a provider catches them and continues in the same call.
struct PendingRoot<'run, 'vm> {
    execution: &'run mut Execution<'vm>,
    index: Option<usize>,
}

impl<'run, 'vm> PendingRoot<'run, 'vm> {
    fn new(execution: &'run mut Execution<'vm>, reserve: bool) -> Result<Self, GcError> {
        let index = if reserve {
            Some(execution.heap.scoped_reserve(1)?)
        } else {
            None
        };
        Ok(Self { execution, index })
    }

    fn set(&mut self, slot: GcSlot) {
        let index = self.index.expect("reference destination reserved");
        // SAFETY: callers supply a fresh allocation or a still-rooted reference.
        unsafe { self.execution.heap.scoped_set(index, slot) };
    }

    fn keep(&mut self) -> usize {
        self.index.take().expect("reference destination reserved")
    }
}

impl Drop for PendingRoot<'_, '_> {
    fn drop(&mut self) {
        if let Some(index) = self.index {
            self.execution.heap.scoped_truncate(index);
        }
    }
}
