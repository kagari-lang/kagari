//! Link a provider's projection into one initialized prefix of a managed receiver.

use std::{any::TypeId, sync::Arc};

use kagari_bytecode::program::SlotBank;
use kagari_types::{scalar::BuiltinType, ty::TyKind};

use crate::{
    heap::storage::native::lanes::{LaneKind, LaneLayout},
    native::binding::{
        NativeFault, NativeInvoker, NativeLinkFault,
        storage::{ManagedStorage, PreparedStorage, scalar_kind},
    },
    vm::native::generic::borrowed::{BorrowedLane, LaneOutput},
};

use super::{
    GenericAdapter, GenericParam, GenericResult, Invoke, PreparedGenericCall,
    PreparedGenericResult, PreparedValue,
};

pub(crate) type BorrowFn = for<'a, 'scope, 'vm> fn(
    &mut BorrowedLane<'a, 'scope, 'vm>,
) -> Result<LaneOutput<'scope>, NativeFault>;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Projection {
    pub(crate) lane: usize,
    pub(crate) call: BorrowFn,
}

impl GenericAdapter {
    /// Borrow one prefix of a unit-metadata receiver for a short, non-reentrant operation.
    ///
    /// Parameter zero is the managed receiver. Remaining parameters and the result
    /// are builtins or the projected element parameter. The lane is a zero-based
    /// position in this receiver's installed layout. Invalid projections fail link.
    /// Scalar calls use the live argument window. Reference and unit elements that
    /// travel through the call keep scoped rooting and retention checks.
    pub fn borrowed(
        params: &'static [GenericParam],
        result: GenericParam,
        lane: usize,
        call: for<'a, 'scope, 'vm> fn(
            &mut BorrowedLane<'a, 'scope, 'vm>,
        ) -> Result<LaneOutput<'scope>, NativeFault>,
    ) -> Self {
        Self {
            params,
            result: GenericResult::Value(result),
            nested: &[],
            invoke: Invoke::Borrowed(Projection { lane, call }),
        }
    }

    pub(super) fn projection_valid(&self) -> bool {
        let GenericResult::Value(result) = self.result else {
            return false;
        };
        matches!(self.params.first(), Some(GenericParam::Managed { .. }))
            && self.nested.is_empty()
            && self
                .params
                .iter()
                .skip(1)
                .copied()
                .chain([result])
                .all(|p| matches!(p, GenericParam::TypeParam(_) | GenericParam::Builtin(_)))
    }
}

#[derive(Debug)]
pub(crate) struct PreparedBorrow {
    pub(crate) projection: Projection,
    // The receiver is the only reference. All following positions are packed
    // scalars whose kinds uniquely identify their builtin types.
    pub(crate) params: Box<[LaneKind]>,
    pub(crate) result: LaneKind,
    pub(crate) tag: u16,
    pub(crate) kind: LaneKind,
}

impl PreparedGenericCall {
    pub(in crate::native) fn into_invoker(
        self,
        storage: &ManagedStorage,
        adapter: &GenericAdapter,
    ) -> Result<NativeInvoker, NativeLinkFault> {
        let Invoke::Borrowed(projection) = self.invoke else {
            return Ok(NativeInvoker::Generic(Arc::new(self)));
        };
        let owner = storage
            .storage_for(self.params[0].value.token)
            .ok_or(NativeLinkFault::Mismatch)?;
        let GenericResult::Value(schema) = adapter.result else {
            return Err(NativeLinkFault::Mismatch);
        };
        let PreparedGenericResult::Single(result) = &self.result else {
            return Err(NativeLinkFault::Mismatch);
        };
        let element_tokens = adapter
            .params
            .iter()
            .zip(&self.params)
            .map(|(param, actual)| (*param, &actual.value))
            .chain([(schema, result)])
            .filter_map(|(param, actual)| {
                matches!(param, GenericParam::TypeParam(_)).then_some(actual.token)
            });
        let kind = prefix(owner, projection.lane, element_tokens)?;
        if !self.callbacks.is_empty() {
            return Err(NativeLinkFault::Mismatch);
        }
        let scoped = self.params[1..]
            .iter()
            .any(|p| p.value.bank == SlotBank::Ref || is_unit(&p.value))
            || result.bank == SlotBank::Ref
            || (matches!(schema, GenericParam::TypeParam(_)) && is_unit(result));
        if scoped {
            return Ok(NativeInvoker::Generic(Arc::new(self)));
        }

        Ok(NativeInvoker::Borrowed(Arc::new(PreparedBorrow {
            projection,
            params: self.params[1..]
                .iter()
                .map(|p| scalar(&p.value))
                .collect::<Result<_, _>>()?,
            result: scalar(result)?,
            tag: owner.tag,
            kind,
        })))
    }
}

fn scalar(value: &PreparedValue) -> Result<LaneKind, NativeLinkFault> {
    match value.ty.kind() {
        TyKind::Builtin(builtin) => scalar_kind(*builtin).ok_or(NativeLinkFault::Mismatch),
        _ => Err(NativeLinkFault::Mismatch),
    }
}

fn is_unit(value: &PreparedValue) -> bool {
    matches!(value.ty.kind(), TyKind::Builtin(BuiltinType::Unit))
}

fn prefix(
    owner: &PreparedStorage,
    lane: usize,
    mut elements: impl Iterator<Item = u32>,
) -> Result<LaneKind, NativeLinkFault> {
    match owner.layouts.get(lane) {
        Some(&LaneLayout::Prefix(kind))
            if owner.payload == TypeId::of::<()>() && elements.all(|t| t == owner.tokens[lane]) =>
        {
            Ok(kind)
        }
        _ => Err(NativeLinkFault::Mismatch),
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;

    use kagari_types::ty::Ty;

    use super::*;

    #[test]
    fn borrowed_prefix_rejects_same_width_elements_from_another_domain() {
        let mut storage = ManagedStorage::default();
        let unsigned = Ty::builtin(BuiltinType::U32);
        let signed = Ty::builtin(BuiltinType::I32);
        storage.install_test_storage::<()>(
            1,
            Box::new([unsigned.clone(), unsigned.clone()]),
            Box::new([
                LaneLayout::Prefix(LaneKind::U32),
                LaneLayout::Ring(LaneKind::U32),
            ]),
        );
        storage
            .prepare_type_token(&signed, &CancellationToken::default())
            .unwrap();
        let owner = storage.storage_for(0).unwrap();
        for lane in [1, 2] {
            assert!(matches!(
                prefix(owner, lane, std::iter::empty()),
                Err(NativeLinkFault::Mismatch)
            ));
        }
        assert!(matches!(
            prefix(owner, 0, storage.type_token(&unsigned).into_iter()),
            Ok(LaneKind::U32)
        ));
        assert!(matches!(
            prefix(owner, 0, storage.type_token(&signed).into_iter()),
            Err(NativeLinkFault::Mismatch)
        ));
    }
}
