//! Snapshot fields and collection elements use the same checked result types.
//! A scalar or string field can be read directly from the retained receiver.
//! Only returning a nested object requires retaining that particular field.

mod views;

use std::sync::Arc;

use kagari_base::identity::ModuleIdentity;
use kagari_exec::declarations::reference::ReferenceAccess;
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::runtime::diagnostics::ConversionStage,
    native::{
        binding::{
            Adapter, NativeFault, NativeInvoker, NativeOutput, NativeValue, Operation,
            ResultEncoding, snapshot::SnapshotScalar, storage::StorageUse,
        },
        provider::{Callback, ProviderIndex},
        shared::{
            Shared, SharedField, SharedType, Snapshot,
            projection::{Projection, ViewRegistration},
        },
    },
    scalar::Scalar,
    vm::{
        Fault,
        conversion::types::{Encode, reference},
        native::NativeCtx,
    },
};

use super::{Cursor, callback, payload_type};

/// A field is borrowed from the receiver. A collection lookup already
/// retained the element, so it can move its handle directly into the actor.
trait Selection<T: Snapshot> {
    fn value(&self) -> &T;

    fn retain(self) -> Shared<T>;
}

impl<T: Snapshot> Selection<T> for Shared<T> {
    fn value(&self) -> &T {
        self.as_ref()
    }

    fn retain(self) -> Shared<T> {
        self
    }
}

impl<P: SharedType, T: Snapshot> Selection<T> for (&Shared<P>, &SharedField<P, T>) {
    fn value(&self) -> &T {
        self.1.select(self.0)
    }

    fn retain(self) -> Shared<T> {
        self.1.project(self.0)
    }
}

trait Element: Snapshot + Sized {
    fn register(_: &mut Vec<ViewRegistration>) {}

    fn scalar() -> Option<fn(&Self) -> u64> {
        None
    }

    fn result(
        index: &ProviderIndex,
        module: &ModuleIdentity,
        storage: &mut Vec<StorageUse>,
    ) -> Option<Ty>;

    fn emit(
        value: impl Selection<Self>,
        target: &Ty,
        cx: &mut NativeCtx<'_, '_>,
    ) -> Result<NativeValue, NativeFault>;
}

fn conversion_error(stage: ConversionStage, error: NativeFault) -> NativeFault {
    match error.into_fault() {
        Fault::Cancelled => NativeFault::from(Fault::Cancelled),
        cause => NativeFault::from(stage.failure(cause)),
    }
}

impl<T: Element> Projection for T {
    fn views(views: &mut Vec<ViewRegistration>) {
        Self::register(views);
    }

    fn prepare<P: SharedType>(
        index: &ProviderIndex,
        field: SharedField<P, Self>,
    ) -> Option<Callback> {
        let mut storage = Vec::new();
        let parent = payload_type::<Shared<P>>(index, &mut storage)?;
        let TyKind::NativeObject(owner) = parent.kind() else {
            return None;
        };
        let target = Self::result(index, owner.declaration.module(), &mut storage)?;
        let signature = Signature {
            params: vec![parent],
            result: target.clone(),
        };
        if let Some(encode) = Self::scalar() {
            let receiver = Some(ReferenceAccess::Shared);
            let operation = Operation(Adapter::Exact {
                callbacks: Box::default(),
                signature: signature.clone(),
                receiver_access: receiver,
                invoker: NativeInvoker::SnapshotScalar(SnapshotScalar::field(field, encode)),
                encoding: ResultEncoding::Direct,
                storage: storage.into_boxed_slice(),
            });
            return Some(Callback {
                signature,
                receiver,
                host: None,
                operation,
            });
        }
        Some(callback(
            signature,
            Some(ReferenceAccess::Shared),
            storage,
            Arc::new(move |mut cx, bases| {
                let mut cursor = Cursor { bases, next: bases };
                let owner = cursor.retain::<Shared<P>>(&mut cx)?;
                Self::emit((&owner, &field), &target, &mut cx)
                    .map(NativeOutput::Value)
                    .map_err(|error| conversion_error(ConversionStage::Output, error))
            }),
        ))
    }
}

macro_rules! scalars {
    ($($ty:ty),+ $(,)?) => {$(
        impl Element for $ty {
            fn scalar() -> Option<fn(&Self) -> u64> {
                Some(|value| Scalar::encode(*value))
            }

            fn result(_: &ProviderIndex, _: &ModuleIdentity, _: &mut Vec<StorageUse>) -> Option<Ty> {
                Some(Ty::builtin(Self::TYPE))
            }

            fn emit(
                value: impl Selection<Self>,
                _: &Ty,
                _: &mut NativeCtx<'_, '_>,
            ) -> Result<NativeValue, NativeFault> {
                Ok(NativeValue::Scalar(Scalar::encode(*value.value())))
            }
        }
    )+};
}

scalars!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64
);

impl Element for String {
    fn result(_: &ProviderIndex, _: &ModuleIdentity, _: &mut Vec<StorageUse>) -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn emit(
        value: impl Selection<Self>,
        _: &Ty,
        cx: &mut NativeCtx<'_, '_>,
    ) -> Result<NativeValue, NativeFault> {
        let root = reference(cx.conversion().encode_str(value.value(), 0)?)?;
        Ok(NativeValue::Managed(root))
    }
}

impl<T: SharedType> Element for T {
    fn result(
        index: &ProviderIndex,
        _: &ModuleIdentity,
        storage: &mut Vec<StorageUse>,
    ) -> Option<Ty> {
        payload_type::<Shared<T>>(index, storage)
    }

    fn emit(
        value: impl Selection<Self>,
        _: &Ty,
        cx: &mut NativeCtx<'_, '_>,
    ) -> Result<NativeValue, NativeFault> {
        let root = reference(value.retain().encode(&mut cx.conversion(), 0)?)?;
        Ok(NativeValue::Managed(root))
    }
}
