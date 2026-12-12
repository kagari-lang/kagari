//! Link declarative operations on a single initialized prefix.

use std::{any::TypeId, sync::Arc};

use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    heap::storage::native::lanes::{LaneKind, LaneLayout},
    native::binding::{
        NativeInvoker, NativeLinkFault,
        storage::{ManagedStorage, PreparedStorage},
    },
};

use super::{
    GenericAdapter, GenericParam, GenericResult, Invoke, PreparedGenericCall, PreparedParameter,
};

#[derive(Clone, Copy, Debug)]
pub(crate) enum IndexOperation {
    Read(&'static str),
    Replace(&'static str),
}

impl IndexOperation {
    pub(crate) fn bounds_error(self) -> &'static str {
        match self {
            Self::Read(error) | Self::Replace(error) => error,
        }
    }
}

impl GenericAdapter {
    /// Read a single prefix lane by u64 position, trapping on a missing element.
    /// The receiver must have unit metadata and one lane of the exact result type.
    pub fn prefix_index(
        params: &'static [GenericParam; 2],
        element: GenericParam,
        bounds_error: &'static str,
    ) -> Self {
        Self {
            params,
            result: GenericResult::Value(element),
            nested: &[],
            invoke: Invoke::Indexed(IndexOperation::Read(bounds_error)),
        }
    }

    /// Replace an initialized prefix element without advancing its revision.
    /// Takes a managed receiver, u64 position and exact element. The receiver
    /// must have unit metadata and one lane. Bounds precede retention checks.
    pub fn prefix_set(params: &'static [GenericParam; 3], bounds_error: &'static str) -> Self {
        Self {
            params,
            result: GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit)),
            nested: &[],
            invoke: Invoke::Indexed(IndexOperation::Replace(bounds_error)),
        }
    }
}

/// A checked non-reference access bound to one linked storage application.
/// No script or host callback receives the borrowed coordinates.
#[derive(Debug)]
pub(crate) struct ScalarIndex {
    pub(crate) operation: IndexOperation,
    pub(crate) params: Box<[PreparedParameter]>,
    pub(crate) tag: u16,
    pub(crate) kind: LaneKind,
    pub(crate) element: Ty,
}

impl PreparedGenericCall {
    pub(in crate::native) fn into_invoker(
        self,
        storage: &ManagedStorage,
    ) -> Result<NativeInvoker, NativeLinkFault> {
        let Invoke::Indexed(operation) = self.invoke else {
            return Ok(NativeInvoker::Generic(Arc::new(self)));
        };
        // The constructors fix the arity and the ordinary adapter checks the
        // declaration and substitution. Prove the layout separately, even
        // when two different types share one physical representation.
        let owner = storage
            .storage_for(self.params[0].value.token)
            .ok_or(NativeLinkFault::Mismatch)?;
        let element = match operation {
            IndexOperation::Read(_) => self.result.single().ok_or(NativeLinkFault::Mismatch)?,
            IndexOperation::Replace(_) => &self.params[2].value,
        };
        let kind = prefix_kind(owner, element.token)?;
        if !matches!(
            self.params[1].value.ty.kind(),
            TyKind::Builtin(BuiltinType::U64)
        ) || !self.callbacks.is_empty()
        {
            return Err(NativeLinkFault::Mismatch);
        }
        if matches!(kind, LaneKind::Ref | LaneKind::Unit) {
            return Ok(NativeInvoker::Generic(Arc::new(self)));
        }
        Ok(NativeInvoker::ScalarIndex(Arc::new(ScalarIndex {
            operation,
            element: element.ty.clone(),
            params: self.params,
            tag: owner.tag,
            kind,
        })))
    }
}

fn prefix_kind(owner: &PreparedStorage, element: u32) -> Result<LaneKind, NativeLinkFault> {
    match owner.layouts.as_ref() {
        [LaneLayout::Prefix(kind)]
            if owner.payload == TypeId::of::<()>() && owner.tokens.as_ref() == [element] =>
        {
            Ok(*kind)
        }
        _ => Err(NativeLinkFault::Mismatch),
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;

    use super::*;

    #[test]
    fn prefix_index_rejects_same_width_elements_from_another_domain() {
        let mut storage = ManagedStorage::default();
        let unsigned = Ty::builtin(BuiltinType::U32);
        let signed = Ty::builtin(BuiltinType::I32);
        storage.install_test_storage::<()>(
            1,
            Box::new([unsigned.clone()]),
            Box::new([LaneLayout::Prefix(LaneKind::U32)]),
        );
        storage
            .prepare_type_token(&signed, &CancellationToken::default())
            .unwrap();
        let owner = storage.storage_for(0).unwrap();
        assert!(matches!(
            prefix_kind(owner, storage.type_token(&unsigned).unwrap()),
            Ok(LaneKind::U32)
        ));
        assert!(matches!(
            prefix_kind(owner, storage.type_token(&signed).unwrap()),
            Err(NativeLinkFault::Mismatch)
        ));
    }
}
