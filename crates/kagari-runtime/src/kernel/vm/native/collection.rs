//! Run collection operations on verified Compact interface boxes.
use std::sync::Arc;

use kagari_bytecode::compact::program::SlotBank;

use crate::{
    kernel::{
        code::{
            ClosureTarget,
            interfaces::{InterfaceCall, InterfaceTarget, ViewId},
        },
        heap::{GcError, GcSlot, roots::Root},
        native::{
            binding::{NativeFault, NativeOutput, NativeValue},
            collection::PreparedCollection,
        },
        vm::{EntryArguments, Fault, TypedRoot, Value, native::NativeCtx},
    },
    native::bundled::collections::{Comparison, INCONSISTENT_LENGTH, equal},
};

impl NativeCtx<'_, '_> {
    pub(in crate::kernel) fn collection_debug(
        self,
        view: ViewId,
        base: usize,
    ) -> Result<NativeOutput, NativeFault> {
        self.cancel().check().map_err(|_| Fault::Cancelled)?;
        let execution = &self.execution;
        let boxed = execution.scratch.refs[base];
        // SAFETY: link checked the receiver and the outgoing window keeps it
        // live. Like the legacy preview, inspect only the box, not its receiver.
        let (application, receiver) =
            unsafe { execution.heap.interface(boxed) }.ok_or(Fault::InvalidInterface)?;
        if receiver.is_null()
            || execution
                .image
                .interface_view(application, view, view)
                .is_none()
        {
            return Err(Fault::InvalidInterface.into());
        }
        let preview = "<interface>";
        let mut text = String::new();
        text.try_reserve_exact(preview.len())
            .map_err(|_| GcError::AllocationFailure)?;
        text.push_str(preview);
        Ok(NativeOutput::Value(NativeValue::String(text)))
    }

    pub(in crate::kernel) fn collection_equality(
        mut self,
        prepared: PreparedCollection,
        base: usize,
    ) -> Result<NativeOutput, NativeFault> {
        let refs = &self.execution.scratch.refs;
        // The parent outgoing window roots both boxes until Native returns.
        let (left, right) = (refs[base], refs[base + 1]);
        let equal = equal(
            &mut CompactComparison {
                cx: &mut self,
                prepared,
            },
            prepared.shape,
            left,
            right,
        )?;
        Ok(NativeOutput::Value(NativeValue::Scalar(u64::from(equal))))
    }
}

struct CompactComparison<'a, 'call, 'vm> {
    cx: &'a mut NativeCtx<'call, 'vm>,
    prepared: PreparedCollection,
}

enum Item {
    Scalar(u64),
    Ref(Root),
}

impl CompactComparison<'_, '_, '_> {
    fn invoke(
        &mut self,
        boxed: GcSlot,
        source: ViewId,
        call: InterfaceCall,
    ) -> Result<Value, Fault> {
        let execution = &mut self.cx.execution;
        // SAFETY: the caller owns the cursor root or the original box is in
        // the Native argument window. The receiver remains live during reentry.
        let (application, receiver) = unsafe { execution.heap.interface(boxed) }
            .filter(|(_, receiver)| !receiver.is_null())
            .ok_or(Fault::InvalidInterface)?;
        let target = execution
            .image
            .interface_method(application, source, call)
            .ok_or(Fault::InvalidInterface)?;
        let (refs, scalars) = receiver.banks();
        let arguments = EntryArguments::Selected { refs, scalars };
        let result = match target {
            InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                execution.reenter_named(slot, arguments)
            }
            InterfaceTarget::Script(ClosureTarget::Exact(body)) => {
                execution.reenter_exact(body, arguments)
            }
            InterfaceTarget::Native(slot) => execution
                .call_native_selected(slot, arguments)
                .map_err(Into::into),
        };
        result.map_err(|error| Fault::NativeCallback(Arc::new(error)))
    }

    fn field(&mut self, parent: &Root, (bank, offset): (SlotBank, usize)) -> Result<Item, Fault> {
        let heap = &mut self.cx.execution.heap;
        let parent = heap.root_slot(parent)?;
        // SAFETY: the exact Option/tuple carrier was checked at link. The
        // parent root keeps the payload live until we copy or root the field;
        // neither projection nor rooting can collect.
        unsafe {
            match bank {
                SlotBank::Scalar => heap
                    .scalars(parent)?
                    .get(offset)
                    .copied()
                    .map(Item::Scalar)
                    .ok_or(Fault::InvalidAggregateLayout),
                SlotBank::Ref => {
                    let field = *heap
                        .refs(parent)?
                        .get(offset)
                        .ok_or(Fault::InvalidAggregateLayout)?;
                    Ok(Item::Ref(heap.root(field)?))
                }
            }
        }
    }
}

impl Comparison for CompactComparison<'_, '_, '_> {
    type Reader = GcSlot;
    type Cursor = TypedRoot;
    type Item = Item;
    type Error = Fault;

    fn len(&mut self, reader: &GcSlot) -> Result<u64, Fault> {
        match self.invoke(*reader, self.prepared.view, self.prepared.len)? {
            Value::Scalar(count) => Ok(count),
            _ => unreachable!("linked len returns u64"),
        }
    }

    fn prepare_comparisons(&mut self) -> Result<(), Fault> {
        // Selected equality targets were resolved together with this adapter.
        Ok(())
    }

    fn cursor(&mut self, reader: &GcSlot) -> Result<TypedRoot, Fault> {
        match self.invoke(*reader, self.prepared.view, self.prepared.iter)? {
            Value::Ref(cursor) => Ok(cursor),
            _ => unreachable!("linked iter returns an Iterator view"),
        }
    }

    fn next(&mut self, cursor: &TypedRoot) -> Result<Option<Item>, Fault> {
        let slot = self.cx.execution.heap.root_slot(cursor.root())?;
        let Value::Ref(step) = self.invoke(slot, self.prepared.cursor, self.prepared.next)? else {
            unreachable!("linked next returns a boxed Option");
        };
        let heap = &self.cx.execution.heap;
        let slot = heap.root_slot(step.root())?;
        // SAFETY: `step` roots the exact Option returned by next.
        let tag = unsafe { heap.layout_tag(slot) }?;
        let option = self.prepared.option;
        if tag == option.none {
            Ok(None)
        } else if tag == option.some {
            self.field(step.root(), (option.payload_bank, 0)).map(Some)
        } else {
            Err(Fault::InvalidAggregateLayout)
        }
    }

    fn pair(&mut self, item: &Item) -> Result<[Item; 2], Fault> {
        let Item::Ref(tuple) = item else {
            unreachable!("linked Map item is a tuple");
        };
        let [key, value] = self.prepared.pair.expect("linked Map carrier");
        Ok([self.field(tuple, key)?, self.field(tuple, value)?])
    }

    fn compare(&mut self, component: usize, a: &Item, b: &Item) -> Result<bool, Fault> {
        let result = match (a, b) {
            (Item::Scalar(a), Item::Scalar(b)) => {
                self.cx.invoke_bound(component, &[], &[*a, *b])?
            }
            (Item::Ref(a), Item::Ref(b)) => {
                let heap = &self.cx.execution.heap;
                let refs = [heap.root_slot(a)?, heap.root_slot(b)?];
                self.cx.invoke_bound(component, &refs, &[])?
            }
            _ => unreachable!("linked PartialEq operands share a bank"),
        };
        match result {
            Value::Scalar(0) => Ok(false),
            Value::Scalar(1) => Ok(true),
            _ => unreachable!("linked PartialEq returns bool"),
        }
    }

    fn poll(&self) -> Result<(), Fault> {
        self.cx.cancel().check().map_err(|_| Fault::Cancelled)
    }

    fn inconsistent_length() -> Fault {
        NativeFault::Failed(INCONSISTENT_LENGTH).into()
    }

    fn allocation_failed(_: &'static str) -> Fault {
        GcError::AllocationFailure.into()
    }
}
