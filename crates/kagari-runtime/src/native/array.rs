//! Prepare the element bank and result contract for a concrete Core array operation.

use crate::heap::arrays::ArrayKind;
use kagari_bytecode::program::SlotBank;
use kagari_exec::{
    declarations::native::{BufferMethod, is_buffer_declaration},
    native_import::{NativeImport, callables::NativeCallableApplication},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use super::binding::ResultEncoding;

#[derive(Debug, Clone, Copy)]
pub(crate) enum ArrayOperation {
    Length,
    Index,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreparedArray {
    pub(crate) operation: ArrayOperation,
    pub(crate) bank: SlotBank,
}

impl ArrayOperation {
    pub(crate) fn prepare(
        self,
        params: &[Ty],
        result: &Ty,
        selected: &[NativeCallableApplication],
    ) -> Option<(PreparedArray, ResultEncoding)> {
        let (receiver, rest) = params.split_first()?;
        let TyKind::Array(element) = receiver.kind() else {
            return None;
        };
        let expected = match (self, rest, selected) {
            (Self::Length, [], []) => matches!(result.kind(), TyKind::Builtin(BuiltinType::U64)),

            (Self::Index, [index], []) => {
                matches!(index.kind(), TyKind::Builtin(BuiltinType::U64))
                    && result == element.as_ref()
            }

            _ => false,
        };
        if !expected {
            return None;
        }
        let prepared = PreparedArray {
            operation: self,
            bank: SlotBank::for_value(element),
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
    pub(crate) kind: ArrayKind,
}

impl PreparedBuffer {
    /// The verified declaration fixes all operand positions and equalities.
    /// Read the instantiated element type once at link time.
    pub(crate) fn new(operation: BufferMethod, import: &NativeImport) -> Option<Self> {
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
        Some(Self {
            operation,
            kind: ArrayKind::for_element(buffer.single_argument()?),
        })
    }
}
