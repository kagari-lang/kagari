//! Array providers are parametric in element type; only the bank affects execution.

use kagari_bytecode::program::SlotBank;
use kagari_exec::native_import::callables::NativeCallableApplication;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ArrayOperation {
    Length,
    IsEmpty,
    Index,
    Equal,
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
    ) -> Option<PreparedArray> {
        let (receiver, rest) = params.split_first()?;
        let TyKind::Array(element) = receiver.kind() else {
            return None;
        };
        let expected = match (self, rest, selected) {
            (Self::Length, [], []) => matches!(result.kind(), TyKind::Builtin(BuiltinType::U64)),
            (Self::IsEmpty, [], []) => matches!(result.kind(), TyKind::Builtin(BuiltinType::Bool)),
            (Self::Index, [index], []) => {
                matches!(index.kind(), TyKind::Builtin(BuiltinType::U64))
                    && result == element.as_ref()
            }
            (Self::Equal, [right], [equal]) => {
                right == receiver
                    && matches!(result.kind(), TyKind::Builtin(BuiltinType::Bool))
                    && equal.signature.result == *result
                    && matches!(equal.signature.params.as_slice(), [a, b] if a == element.as_ref() && b == a)
            }
            _ => false,
        };
        expected.then(|| PreparedArray {
            operation: self,
            bank: SlotBank::for_value(element),
        })
    }
}
