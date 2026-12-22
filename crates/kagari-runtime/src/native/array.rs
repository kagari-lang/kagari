//! Prepare the element bank and result contract for a concrete Core array operation.

use kagari_bytecode::program::{CompactTarget, contract::Native};
use kagari_exec::{
    declarations::native::{BufferMethod, is_buffer_declaration},
    layout::storage::{ArrayStorage, StorageLayouts},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use std::slice;

use super::binding::ResultEncoding;

#[derive(Debug, Clone, Copy)]
pub(crate) enum ArrayOperation {
    Length,
    Index,
    FromFn,
    Fill,
    Copy,
    CopyFrom,
    CopyWithin,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreparedArray {
    pub(crate) operation: ArrayOperation,
    pub(crate) storage: ArrayStorage,
}

impl PreparedArray {
    pub(crate) fn is_move(self) -> bool {
        matches!(
            self.operation,
            ArrayOperation::CopyFrom | ArrayOperation::CopyWithin
        )
    }
}

impl ArrayOperation {
    pub(crate) fn prepare(
        self,
        params: &[Ty],
        result: &Ty,
        selected: &[CompactTarget],
        storage_layouts: &StorageLayouts,
    ) -> Option<(PreparedArray, ResultEncoding)> {
        if !selected.is_empty() {
            return None;
        }
        let array = match self {
            Self::FromFn => result,
            _ => params.first()?,
        };
        let element = array.array_element()?;
        let uint = Ty::builtin(BuiltinType::U64);
        let unit = Ty::builtin(BuiltinType::Unit);
        let expected = match (self, params) {
            (Self::Length, [_]) => result == &uint,
            (Self::Index, [_, key]) => key == &uint && result == element,
            (Self::FromFn, [count, make]) => {
                count == &uint
                    && matches!(make.kind(), TyKind::Function { params, result } if params.as_slice() == slice::from_ref(&uint) && result.as_ref() == element)
            }
            (Self::Fill, [_, value]) => value == element && result == &unit,
            (Self::Copy, [_]) => result == array,
            (Self::CopyFrom, [_, source]) => source == array && result == &unit,
            (Self::CopyWithin, [_, from, to, count]) => {
                from == &uint && to == &uint && count == &uint && result == &unit
            }
            _ => false,
        };
        if !expected {
            return None;
        }
        let prepared = PreparedArray {
            operation: self,
            storage: storage_layouts.array(element),
        };
        // An array of Never can exist, but its checked index can only fail.
        // Length still returns an ordinary scalar value.
        let encoding = if matches!(self, Self::Index) && element.is_never() {
            ResultEncoding::Never
        } else {
            ResultEncoding::Direct
        };
        Some((prepared, encoding))
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreparedBuffer {
    pub(crate) operation: BufferMethod,
    pub(crate) storage: ArrayStorage,
}

impl PreparedBuffer {
    /// Slot moves need no incoming value conversion or Host retention.
    pub(crate) fn is_move(self) -> bool {
        matches!(
            self.operation,
            BufferMethod::Copy
                | BufferMethod::Release
                | BufferMethod::Swap
                | BufferMethod::ShiftLeft
        )
    }

    /// The verified declaration fixes all operand positions and equalities.
    /// Read the instantiated element type once at link time.
    pub(crate) fn new(
        operation: BufferMethod,
        import: &Native,
        storage_layouts: &StorageLayouts,
    ) -> Option<Self> {
        if BufferMethod::for_id(&import.instance.declaration)? != operation {
            return None;
        }
        let signature = &import.signature;
        let owner = match operation {
            BufferMethod::New => &signature.result,
            _ => signature.params.first()?,
        };
        let TyKind::NativeObject(buffer) = owner.kind() else {
            return None;
        };
        if !is_buffer_declaration(&buffer.declaration) || !buffer.associated_types.is_empty() {
            return None;
        }
        let item = buffer.single_argument()?;
        Some(Self {
            operation,
            storage: storage_layouts.array(item),
        })
    }
}
