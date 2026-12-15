//! Core Result policy for a private pair of checked script Futures.

use kagari_exec::abi::representation::SlotBank;
use kagari_types::ty::Ty;

use crate::{
    heap::{GcError, GcHeap, GcSlot},
    task::pair::{PairPlan, result_parameters},
    vm::{Fault, TypedRoot, Value, poll_heap},
};

// Independent verification fixes Core Result's two ordinals and substituted
// single-field layout.
const OK: u16 = 0;
const ERR: u16 = 1;

pub(super) struct TryJoin {
    success_banks: [SlotBank; 2],
    output: Ty,
}

impl TryJoin {
    pub(super) fn from_plan(plan: &PairPlan) -> Self {
        Self {
            success_banks: plan.inputs.each_ref().map(|input| {
                SlotBank::for_value(result_parameters(input).expect("checked Result input")[0])
            }),
            output: plan.output.clone(),
        }
    }

    pub(super) fn observe(
        &self,
        heap: &mut GcHeap,
        outputs: &[Option<Value>; 2],
        index: usize,
    ) -> Result<Option<TypedRoot>, Fault> {
        let observed = result_root(outputs[index].as_ref().expect("observed branch output"))?;
        let slot = heap.root_slot(observed.root())?;
        // SAFETY: this root holds the observed branch's exact Result in this heap.
        match unsafe { heap.layout_tag(slot) }? {
            ERR => {
                // Both boxed and immediate slots carry the active variant's
                // fields independently of T. Readers accept either storage
                // even when a new Result<(T, U), E> would construct a box.
                Ok(Some(TypedRoot {
                    ty: self.output.clone(),
                    root: observed.root().clone(),
                }))
            }
            OK => match outputs.each_ref().map(Option::as_ref) {
                [Some(left), Some(right)] => self.pack_success(heap, [left, right]).map(Some),
                _ => Ok(None),
            },
            _ => Err(Fault::InvalidAggregateLayout),
        }
    }

    fn pack_success(&self, heap: &mut GcHeap, values: [&Value; 2]) -> Result<TypedRoot, Fault> {
        let mut refs = [GcSlot::NULL; 2];
        let mut scalars = [0; 2];
        let (mut ref_count, mut scalar_count) = (0, 0);
        for (value, bank) in values.into_iter().zip(self.success_banks) {
            let slot = heap.root_slot(result_root(value)?.root())?;
            let mut inline = 0;
            // SAFETY: both outputs are rooted and already observed as Ok.
            let (fields, bits) =
                unsafe { (heap.refs(slot)?, heap.value_scalars(slot, &mut inline)?) };
            match (bank, fields, bits) {
                (SlotBank::Ref, [field], []) => {
                    refs[ref_count] = *field;
                    ref_count += 1;
                }
                (SlotBank::Scalar, [], [bits]) => {
                    scalars[scalar_count] = *bits;
                    scalar_count += 1;
                }
                _ => return Err(Fault::InvalidAggregateLayout),
            }
        }
        let upcoming = heap
            .upcoming_tail_bytes(ref_count, scalar_count)?
            .checked_add(heap.upcoming_tail_bytes(1, 0)?)
            .ok_or(GcError::LayoutOverflow)?;
        // SAFETY: this scheduler publication has no running banks. Both input
        // Results and all other suspended values have registered roots. Admit
        // the exact two-object batch, then publish without an intervening GC.
        unsafe { poll_heap(heap, &[], upcoming) }?;
        // SAFETY: the rooted input Results already admitted these payloads to
        // enum storage; adding a transparent tuple preserves that constraint.
        // Both bounded allocations and rooting run without a safepoint.
        let root = unsafe {
            let tuple = heap.alloc_tuple(&refs[..ref_count], &scalars[..scalar_count])?;
            let wrapped = heap.alloc(OK, &[tuple], &[])?;
            heap.root(wrapped)?
        };
        Ok(TypedRoot {
            ty: self.output.clone(),
            root,
        })
    }
}

fn result_root(value: &Value) -> Result<&TypedRoot, Fault> {
    match value {
        Value::Ref(root) => Ok(root),
        _ => Err(Fault::InvalidAggregateLayout),
    }
}
