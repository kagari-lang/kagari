//! Checked values, scopes and dispatch for open-generic Native providers.

use std::{
    any::TypeId,
    iter::successors,
    marker::PhantomData,
    slice,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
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
        GcError, GcSlot, InterfaceReceiver,
        storage::native::lanes::{LaneError, LaneGuard, LaneValue},
    },
    native::{
        binding::{
            NativeFault, PreparedCallback, PreparedNativeCall, PreparedNativeResult,
            PreparedRefResult,
            storage::{NativeStorageFault, PreparedStorage},
        },
        generic::{PreparedGenericCall, PreparedValue},
        payload::NativeData,
    },
    scalar::Scalar,
    vm::{
        EntryArguments, Execution, ExecutionError, Fault, Returned, call::CallHandoff, poll_heap,
        reentry::ScopedReturn, valid_scalar,
    },
};

mod lanes;

#[cfg(test)]
mod tests;

type Brand<'scope> = PhantomData<fn(&'scope ()) -> &'scope ()>;

/// An exact script value belonging to a live generic Native scope.
/// References stay rooted until their scope ends; no heap slot is exposed.
#[derive(Clone)]
pub struct GenericValue<'scope> {
    data: ValueData,
    scope: u64,
    brand: Brand<'scope>,
}

#[derive(Clone)]
struct ValueData {
    token: u32,
    carrier: LaneValue,
    storage: Option<Arc<PreparedStorage>>,
}

/// The checked result of a generic Native provider. `Option` selects the
/// linked Core Option layout; `Value` returns a direct value (including Unit).
pub enum GenericOutput<'scope> {
    Value(GenericValue<'scope>),
    Option(Option<GenericValue<'scope>>),
}

/// An accessor for one specific lane of one rooted managed owner.
/// A credential from another owner or an inactive scope is not accepted.
#[derive(Clone, Copy)]
pub struct LaneId<'scope> {
    owner: usize,
    index: usize,
    scope: u64,
    brand: Brand<'scope>,
}

/// The checked, call-local interface for a linked generic Native provider.
/// It owns no lasting roots and never exposes raw VM carriers or Heap loans.
pub struct GenericCtx<'scope, 'vm> {
    execution: &'scope mut Execution<'vm>,
    prepared: &'scope PreparedGenericCall,
    selected: &'scope [PreparedCallback],
    bases: [usize; 2],
    scope: Scope<'scope>,
}

struct Scope<'scope> {
    id: u64,
    parent: Option<&'scope Scope<'scope>>,
    guard: Option<(GcSlot, &'scope LaneGuard)>,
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
        Ok(Self { id, parent, guard })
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
    /// The cancellation token for this execution. Poll it in long Rust loops.
    pub fn cancel(&self) -> &CancellationToken {
        self.execution.cancel
    }

    /// Fetch a checked argument by its zero-based position in the declaration.
    pub fn arg(&mut self, index: usize) -> Result<GenericValue<'scope>, NativeFault> {
        let expected = self
            .prepared
            .params
            .get(index)
            .ok_or(GcError::InvalidIndex)?;
        let bank = SlotBank::for_value(&expected.ty);
        let offset = self.prepared.params[..index]
            .iter()
            .filter(|param| SlotBank::for_value(&param.ty) == bank)
            .count();
        let returned = match bank {
            SlotBank::Ref => Returned::Ref(self.execution.scratch.refs[self.bases[0] + offset]),
            SlotBank::Scalar if is_unit(&expected.ty) => Returned::Unit,
            SlotBank::Scalar => {
                Returned::Scalar(self.execution.scratch.scalars[self.bases[1] + offset])
            }
        };
        let mut root = PendingRoot::new(self.execution, bank == SlotBank::Ref)?;
        let data = capture(&mut root, expected, returned)?;
        drop(root);
        Ok(self.mint(data))
    }

    /// Encode an exact Rust scalar whose type is prepared in the active image.
    pub fn scalar<T: Scalar>(&self, value: T) -> Result<GenericValue<'scope>, NativeFault> {
        let token = self.scalar_token::<T>()?;
        let carrier = if T::TYPE == BuiltinType::Unit {
            LaneValue::Unit
        } else {
            LaneValue::Scalar(value.encode())
        };
        Ok(self.mint(ValueData {
            token,
            carrier,
            storage: None,
        }))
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
            .type_token(&Ty::builtin(T::TYPE))
            .ok_or_else(type_mismatch)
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
        let (prepared, selected, bases) = (self.prepared, self.selected, self.bases);
        self.execution.with_temp_roots(|execution| {
            run(&mut GenericCtx {
                execution,
                prepared,
                selected,
                bases,
                scope,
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
        self.with_promoted_value(None, run)
    }

    fn with_promoted_value(
        &mut self,
        guard: Option<(GcSlot, &LaneGuard)>,
        run: impl for<'inner> FnOnce(
            &mut GenericCtx<'inner, 'vm>,
        ) -> Result<Option<GenericValue<'inner>>, NativeFault>,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let scope = Scope::new(Some(&self.scope), guard)?;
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
        let expected = &self.prepared.result;
        let storage = expected
            .storage
            .as_ref()
            .ok_or(NativeStorageFault::Mismatch)?;
        check_payload::<T>(storage)?;
        let mut root = PendingRoot::new(self.execution, true)?;
        let next = root
            .execution
            .heap
            .upcoming_lane_native_bytes::<T>(&storage.kinds)?;
        poll_allocation(root.execution, next)?;
        let slot = root
            .execution
            .heap
            .alloc_lane_native(storage.tag, data, &storage.kinds)?;
        let data = capture(&mut root, expected, Returned::Ref(slot))?;
        drop(root);
        Ok(self.mint(data))
    }

    /// Call the exact script or Native target selected by the linked callable
    /// requirement. Arguments must match its checked signature, in source order.
    /// Reference results are handed off to this scope before the nested frame
    /// exits. Legacy Native adapters may acquire their own roots internally.
    /// A trap from the selected target also fails the enclosing Native call.
    pub fn invoke_selected(
        &mut self,
        index: usize,
        args: &[&GenericValue<'_>],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let target = *self.selected.get(index).ok_or(Fault::InvalidCallable)?;
        let signature = self
            .prepared
            .callbacks
            .get(index)
            .ok_or(Fault::InvalidCallable)?;
        if args.len() != signature.params.len() {
            return Err(NativeFault::Failed("wrong generic Native callback arity"));
        }
        let mut refs = Vec::new();
        let mut scalars = Vec::new();
        let ref_count = signature
            .params
            .iter()
            .filter(|param| SlotBank::for_value(&param.ty) == SlotBank::Ref)
            .count();
        refs.try_reserve_exact(ref_count)
            .map_err(|_| GcError::AllocationFailure)?;
        scalars
            .try_reserve_exact(args.len() - ref_count)
            .map_err(|_| GcError::AllocationFailure)?;
        for (value, expected) in args.iter().zip(&signature.params) {
            match self.checked_value(value, expected)? {
                LaneValue::Unit => scalars.push(0),
                LaneValue::Scalar(bits) => scalars.push(bits),
                LaneValue::Ref(index) => {
                    let slot = self.execution.heap.scoped_slot(index);
                    self.execution.validate_host_entry(slot, &expected.ty)?;
                    refs.push(slot);
                }
            }
        }
        let args = EntryArguments::Selected {
            refs: &refs,
            scalars: &scalars,
        };
        self.execution.check_reentry_failure()?;
        // The scoped runner also needs a valid slot on scalar or Unit exits.
        let reserve = SlotBank::for_value(&signature.result.ty) == SlotBank::Ref
            || matches!(target, PreparedCallback::Script(_));
        let mut root = PendingRoot::new(self.execution, reserve)?;
        let result = match target {
            PreparedCallback::Script(target) => {
                let dst = root.index.expect("script callback result slot reserved");
                root.execution
                    .reenter_scoped(target, args, dst)
                    .map(|returned| match returned {
                        ScopedReturn::Unit => Returned::Unit,
                        ScopedReturn::Scalar(bits) => Returned::Scalar(bits),
                        ScopedReturn::Ref => Returned::Ref(root.execution.heap.scoped_slot(dst)),
                    })
            }
            PreparedCallback::Native(slot) => {
                let dst = root.index;
                root.execution
                    .call_native_selected_with(slot, args, |execution, _, returned| {
                        if let Returned::Ref(slot) = returned {
                            let dst = dst.ok_or(Fault::InvalidCallable)?;
                            // SAFETY: materialization keeps the result live until publication.
                            unsafe { execution.heap.scoped_set(dst, slot) };
                        }
                        Ok(returned)
                    })
                    .map_err(ExecutionError::from)
            }
        };
        let returned = result.map_err(|error| {
            let error = Arc::new(error);
            // A script trap is not a Rust-level recovery boundary. Preserve it
            // even if the provider discards the Result of the selected call.
            let failure = &mut root.execution.scratch.reentry_failure;
            if failure.is_none() {
                *failure = Some(Arc::clone(&error));
            }
            NativeFault::Execution(error)
        })?;
        root.execution.check_reentry_failure()?;
        if let Returned::Ref(slot) = returned {
            root.execution
                .check_parkable(slice::from_ref(&slot), false)?;
        }
        let data = capture(&mut root, &signature.result, returned)?;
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
            LaneValue::Ref(index) if SlotBank::for_value(&expected.ty) == SlotBank::Ref => {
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
            Ok(match this.checked_value(value, &this.prepared.result)? {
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
            (PreparedNativeResult::Ref { encoding, vtable }, value) => {
                let slot = match (encoding, value) {
                    (PreparedRefResult::Direct, GenericOutput::Value(value)) => {
                        let Returned::Ref(slot) = direct(self, &value)? else {
                            return Err(type_mismatch().into());
                        };
                        slot
                    }
                    (PreparedRefResult::Option(layout), GenericOutput::Option(value)) => {
                        let payload = value
                            .as_ref()
                            .map(|value| direct(self, value))
                            .transpose()?;
                        materialize_option(self.execution, layout, payload)?
                    }
                    _ => return Err(type_mismatch().into()),
                };
                if let Some(table) = vtable {
                    let mut root = PendingRoot::new(self.execution, true)?;
                    root.set(slot);
                    let upcoming = root.execution.heap.upcoming_tail_bytes(1, 0)?;
                    poll_allocation(root.execution, upcoming)?;
                    Returned::Ref(
                        root.execution
                            .box_interface(table, InterfaceReceiver::Ref(slot))?,
                    )
                } else {
                    Returned::Ref(slot)
                }
            }
            _ => return Err(type_mismatch().into()),
        };
        if let Returned::Ref(slot) = result {
            self.execution
                .check_parkable(slice::from_ref(&slot), false)?;
        }
        Ok(result)
    }
}

impl Execution<'_> {
    pub(super) fn invoke_generic(
        &mut self,
        linked: &PreparedNativeCall,
        prepared: &PreparedGenericCall,
        bases: [usize; 2],
        handoff: Option<CallHandoff>,
    ) -> Result<Returned, Fault> {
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
        let mut cx = GenericCtx {
            execution: self,
            prepared,
            selected: &linked.selected,
            bases,
            scope,
        };
        let output = (prepared.invoke)(&mut cx);
        if let Some(handoff) = handoff {
            handoff.restore(cx.execution.scratch);
        }
        cx.execution.check_native_exit()?;
        cx.materialize(linked.result, output.map_err(NativeFault::into_fault)?)
    }
}

fn validate_arguments(
    execution: &Execution<'_>,
    params: &[PreparedValue],
    [mut r, mut s]: [usize; 2],
) -> Result<(), NativeFault> {
    for param in params {
        match SlotBank::for_value(&param.ty) {
            SlotBank::Ref => {
                if execution.scratch.refs[r].is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                r += 1;
            }
            SlotBank::Scalar => {
                if !valid_scalar(&param.ty, execution.scratch.scalars[s]) {
                    return Err(NativeFault::InvalidScalar);
                }
                s += 1;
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
        Returned::Unit if is_unit(&expected.ty) => LaneValue::Unit,
        Returned::Scalar(bits) if !is_unit(&expected.ty) && valid_scalar(&expected.ty, bits) => {
            LaneValue::Scalar(bits)
        }
        Returned::Ref(slot)
            if SlotBank::for_value(&expected.ty) == SlotBank::Ref && !slot.is_null() =>
        {
            root.set(slot);
            LaneValue::Ref(root.keep())
        }
        Returned::Scalar(_) => return Err(NativeFault::InvalidScalar),
        _ => return Err(type_mismatch()),
    };
    Ok(ValueData {
        carrier,
        token: expected.token,
        storage: expected.storage.clone(),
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
    unsafe {
        poll_heap(
            execution.heap,
            &execution.scratch.refs,
            execution.cancel,
            upcoming,
        )
    }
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
