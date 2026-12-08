//! Owned conversion of immediate Compact aggregate children.

use std::{fmt, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::program::SlotBank;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::kernel::{
    code::aggregate::{FieldTag, field_position},
    scalar::Scalar,
};

use super::{
    Execution, Fault, Returned, TypedRoot, Vm,
    aggregate::{check_field_tag, read_tail_element},
    valid_scalar,
};

pub(crate) mod derive;
pub(crate) mod named;
pub(in crate::kernel) mod schema;
#[cfg(feature = "serde")]
pub(crate) mod serde;
#[cfg(test)]
mod tests;
pub(crate) mod types;

#[derive(Debug)]
pub(in crate::kernel) enum DtoMember {
    Field(String),
    Element(usize),
}

impl fmt::Display for DtoMember {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => write!(formatter, "field {name}"),
            Self::Element(index) => write!(formatter, "element {index}"),
        }
    }
}

pub(super) fn at_member(cause: Fault, member: DtoMember) -> Fault {
    match cause {
        Fault::Cancelled => cause,
        cause => Fault::DtoMember {
            member,
            cause: Box::new(cause),
        },
    }
}

/// A conversion carrier keeps the exact scalar type or an independent actor root.
pub(in crate::kernel) enum DtoValue {
    Scalar { ty: BuiltinType, bits: u64 },
    Ref(TypedRoot, Option<Arc<DtoAncestor>>),
}

pub(in crate::kernel) struct DtoAncestor {
    root: TypedRoot,
    parent: Option<Arc<Self>>,
}

impl DtoValue {
    pub(in crate::kernel) fn from_root(root: TypedRoot) -> Self {
        Self::Ref(root, None)
    }

    fn root(&self) -> Result<&TypedRoot, Fault> {
        match self {
            Self::Ref(root, _) => Ok(root),
            Self::Scalar { .. } => Err(Fault::InvalidAggregateLayout),
        }
    }

    pub(in crate::kernel) fn from_scalar<T: Scalar>(value: T) -> Self {
        Self::Scalar {
            ty: T::TYPE,
            bits: value.encode(),
        }
    }

    pub(in crate::kernel) fn scalar<T: Scalar>(&self) -> Option<T> {
        match self {
            Self::Scalar { ty, bits } if *ty == T::TYPE => T::decode(*bits),
            _ => None,
        }
    }

    fn check(&self, expected: &Ty) -> Result<(), Fault> {
        let matching = match self {
            Self::Scalar { ty, bits } => {
                matches!(expected.kind(), TyKind::Builtin(expected) if expected == ty)
                    && valid_scalar(expected, *bits)
            }
            Self::Ref(root, _) => root.ty() == expected,
        };
        if matching {
            Ok(())
        } else {
            Err(Fault::InvalidAggregateLayout)
        }
    }
}

/// One linked aggregate application and its authored-order fields. The linker
/// supplies the already verified types and, for an enum, the selected variant.
pub(in crate::kernel) struct DtoLayout {
    ty: Ty,
    tag: FieldTag,
    fields: Box<[DtoField]>,
    counts: [usize; 2],
    reports_failure: bool,
}

struct DtoField {
    ty: Ty,
    bank: SlotBank,
    offset: usize,
}

impl DtoLayout {
    pub(in crate::kernel) fn new(
        ty: Ty,
        tag: FieldTag,
        fields: impl ExactSizeIterator<Item = Ty>,
        reports_failure: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, Fault> {
        let mut counts = [0; 2];
        let mut layout = Vec::new();
        layout
            .try_reserve_exact(fields.len())
            .map_err(|_| Fault::AllocationFailure)?;
        for ty in fields {
            cancel.check().map_err(|_| Fault::Cancelled)?;
            let (bank, offset) = field_position(&mut counts, &ty);
            layout.push(DtoField { ty, bank, offset });
        }
        Ok(Self {
            ty,
            tag,
            fields: layout.into_boxed_slice(),
            counts,
            reports_failure,
        })
    }
}

impl Vm {
    pub(in crate::kernel) fn dto_snapshot(
        &mut self,
        layout: &DtoLayout,
        receiver: &TypedRoot,
        cancel: &CancellationToken,
    ) -> Result<Vec<DtoValue>, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            execution.dto_snapshot(layout, receiver)
        })
    }

    pub(in crate::kernel) fn dto_construct(
        &mut self,
        layout: &DtoLayout,
        values: &[DtoValue],
        cancel: &CancellationToken,
    ) -> Result<TypedRoot, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            execution.dto_construct(layout, values)
        })
    }
}

impl Execution<'_> {
    /// Snapshot every immediate child before invoking a visitor. Every returned
    /// reference owns a root, so an alias may change or collect the receiver
    /// between visits without changing the captured children.
    pub(in crate::kernel) fn dto_snapshot(
        &mut self,
        layout: &DtoLayout,
        receiver: &TypedRoot,
    ) -> Result<Vec<DtoValue>, Fault> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        if receiver.ty() != &layout.ty {
            return Err(Fault::InvalidAggregateLayout);
        }
        let slot = self.heap.root_slot(receiver.root())?;
        self.check_parkable(&[slot], false)?;
        // SAFETY: the receiver owns an actor root. These lengths are read
        // without keeping any borrow across a root operation or a visitor.
        let actual = unsafe {
            check_field_tag(self.heap, slot, layout.tag)?;
            [self.heap.refs(slot)?.len(), self.heap.scalars(slot)?.len()]
        };
        if actual != layout.counts {
            return Err(Fault::InvalidAggregateLayout);
        }

        let mut children = Vec::new();
        children
            .try_reserve_exact(layout.fields.len())
            .map_err(|_| Fault::AllocationFailure)?;
        for field in &layout.fields {
            self.cancel.check().map_err(|_| Fault::Cancelled)?;
            // SAFETY: the exact rooted nominal or tuple and count checks above,
            // plus the verified layout, establish every field coordinate.
            let value = unsafe { read_tail_element(self.heap, slot, field.bank, field.offset) }?
                .ok_or(Fault::InvalidAggregateLayout)?;
            let value = match value {
                Returned::Ref(child) => {
                    // SAFETY: the receiver still roots its original child. No
                    // user code, collection, or mutation can intervene here.
                    DtoValue::from_root(TypedRoot {
                        ty: field.ty.clone(),
                        root: unsafe { self.heap.root(child) }?,
                    })
                }
                Returned::Scalar(bits) if valid_scalar(&field.ty, bits) => {
                    let TyKind::Builtin(ty) = field.ty.kind() else {
                        return Err(Fault::InvalidAggregateLayout);
                    };
                    DtoValue::Scalar { ty: *ty, bits }
                }
                Returned::Scalar(_) | Returned::Unit => return Err(Fault::InvalidAggregateLayout),
            };
            children.push(value);
        }
        Ok(children)
    }

    /// Validate every child and reserve the complete aggregate before publishing
    /// its sole result root. The staging values protect their references through
    /// the allocation poll and are owned by the calling conversion scope.
    pub(in crate::kernel) fn dto_construct(
        &mut self,
        layout: &DtoLayout,
        values: &[DtoValue],
    ) -> Result<TypedRoot, Fault> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        if values.len() != layout.fields.len() {
            return Err(Fault::InvalidAggregateLayout);
        }
        let mut refs = Vec::new();
        let mut scalars = Vec::new();
        refs.try_reserve_exact(layout.counts[0])
            .and_then(|()| scalars.try_reserve_exact(layout.counts[1]))
            .map_err(|_| Fault::AllocationFailure)?;
        for (field, value) in layout.fields.iter().zip(values) {
            self.cancel.check().map_err(|_| Fault::Cancelled)?;
            value.check(&field.ty)?;
            match value {
                DtoValue::Ref(value, _) => refs.push(self.heap.root_slot(value.root())?),
                DtoValue::Scalar { bits, .. } => scalars.push(*bits),
            }
        }
        self.check_parkable(&refs, false)?;
        if !matches!(layout.tag, FieldTag::Tuple) {
            self.reject_host_storage(&refs)?;
        }
        let trace = if layout.reports_failure && !self.scratch.frames.is_empty() {
            Some(self.capture_error_trace()?)
        } else {
            None
        };
        self.poll_tail(layout.counts)?;
        // SAFETY: the verified layout fixes the tag and bank order. The
        // validated input roots keep every copied slot live through allocation
        // and no collection occurs between allocating and rooting the result.
        let slot = unsafe {
            match (layout.tag, trace) {
                (FieldTag::Tuple, _) => self.heap.alloc_tuple(&refs, &scalars),
                (FieldTag::Struct, _) => {
                    self.heap.alloc_struct(self.image.epoch(), &refs, &scalars)
                }
                (FieldTag::Enum(tag), None) => self.heap.alloc(tag, &refs, &scalars),
                (FieldTag::Enum(tag), Some(trace)) => self
                    .heap
                    .alloc_with_error_trace(tag, &refs, &scalars, trace),
            }
        }?;
        Ok(TypedRoot {
            ty: layout.ty.clone(),
            // SAFETY: this fresh allocation is live and the heap has not collected.
            root: unsafe { self.heap.root(slot) }?,
        })
    }
}
