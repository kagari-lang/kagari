use super::Checker;
use crate::compact::{
    catalog::range_bound_import,
    program::{SlotBank, SlotType},
    verify::{
        VerifyError,
        flow::{Effect, Window},
        require,
    },
};
use kagari_types::{range::RangeKind, scalar::BuiltinType, ty::TyKind};

impl Checker<'_, '_> {
    pub(super) fn make_range(
        &self,
        dst: u32,
        [start, end]: [Option<u32>; 2],
        kind: RangeKind,
    ) -> Result<Effect, VerifyError> {
        let layout = self.layout;
        let (local, slot) = layout.local(SlotBank::Ref, dst)?;
        let SlotType::Value(ty) = slot else {
            return Err(VerifyError::InvalidProduct("exact range value required"));
        };
        let TyKind::Range(item, actual_kind) = ty.kind() else {
            return Err(VerifyError::InvalidProduct("exact range value required"));
        };
        require(kind == *actual_kind, "range constructor kind")?;
        let endpoint = |register: u32| layout.value(SlotBank::Scalar, register, item);
        Ok(Effect {
            reads: [
                start.map(endpoint).transpose()?,
                end.map(endpoint).transpose()?,
                None,
            ],
            write: Some(local),
            window: Window::Clean("dirty outgoing window at range construction"),
            ..Effect::default()
        })
    }

    pub(super) fn range_bound(
        &self,
        dst: u32,
        range: u32,
        upper: u32,
        import: u32,
        index: u32,
    ) -> Result<Effect, VerifyError> {
        let module = self.product.module(self.owner);
        let native = range_bound_import(module, import)?;
        let result = &native.signature.result;
        let ([range_ty, _], TyKind::Enum(bound)) =
            (native.signature.params.as_slice(), result.kind())
        else {
            return Err(VerifyError::InvalidProduct("RangeBound signature"));
        };
        // Catalog admission authenticates Core's schema and the applied enum ABI,
        // including ordered variant IDs, payload types, and reporting flags.
        require(
            module
                .enumerations
                .get(index as usize)
                .is_some_and(|layout| {
                    layout.declaration == bound.declaration && layout.arguments == bound.arguments
                }),
            "exact RangeBound result layout",
        )?;
        let layout = self.layout;
        Ok(Effect {
            reads: [
                Some(layout.value(SlotBank::Ref, range, range_ty)?),
                Some(layout.scalar(upper, BuiltinType::Bool)?),
                None,
            ],
            write: Some(layout.value(SlotBank::Ref, dst, result)?),
            window: Window::Clean("dirty outgoing window at RangeBound call"),
            ..Effect::default()
        })
    }
}
