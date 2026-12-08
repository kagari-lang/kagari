//! Link the exact iterator and next carriers of the numeric reductions.
use kagari_bytecode::compact::program::SlotBank;
use kagari_exec::{
    native_import::callables::NativeCallableApplication,
    numeric_exec::payload::{ScalarBinaryOp, operation::ScalarOperation},
};
use kagari_types::{
    integer::IntegerOp,
    language::binding::option,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::kernel::code::aggregate::NativeOptionLayout;

use super::binding::NativeLinkFault;

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) struct Reduction {
    pub(in crate::kernel) item: BuiltinType,
    pub(in crate::kernel) product: bool,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) struct PreparedReduction {
    pub(in crate::kernel) operation: ScalarOperation,
    pub(in crate::kernel) initial: u64,
    pub(in crate::kernel) source: SlotBank,
    pub(in crate::kernel) next: NativeOptionLayout,
}

impl Reduction {
    pub(in crate::kernel) fn prepare(
        self,
        params: &[Ty],
        result: &Ty,
        selected: &[NativeCallableApplication],
        option_layout: &impl Fn(&Ty) -> Result<NativeOptionLayout, NativeLinkFault>,
    ) -> Option<PreparedReduction> {
        let ([source], [iter, next]) = (params, selected) else {
            return None;
        };
        let cursor = &iter.signature.result;
        if !matches!(result.kind(), TyKind::Builtin(kind) if *kind == self.item)
            || iter.signature.params != params
            || !matches!(cursor.kind(), TyKind::Trait(_))
            || !matches!(next.signature.params.as_slice(), [parameter] if parameter == cursor)
            || next.signature.result != option(result.clone())
        {
            return None;
        }
        let operation = if self.item.integer_layout().is_some() {
            let mode = if self.product {
                IntegerOp::CheckedMul
            } else {
                IntegerOp::CheckedAdd
            };
            ScalarOperation::integer(mode, self.item, Some(self.item))?
        } else {
            let mode = if self.product {
                ScalarBinaryOp::Mul
            } else {
                ScalarBinaryOp::Add
            };
            ScalarOperation::binary(mode, self.item)?
        };
        let initial = match self.item {
            BuiltinType::F32 => u64::from(f32::from(u8::from(self.product)).to_bits()),
            BuiltinType::F64 => f64::from(u8::from(self.product)).to_bits(),
            _ => u64::from(self.product),
        };
        Some(PreparedReduction {
            operation,
            initial,
            source: SlotBank::for_value(source),
            next: option_layout(&next.signature.result).ok()?,
        })
    }
}
