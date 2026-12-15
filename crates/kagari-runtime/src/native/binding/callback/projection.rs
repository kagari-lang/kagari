//! A field getter is a checked shared-receiver call with no user arguments.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::Arc,
};

use kagari_exec::declarations::reference::ReferenceAccess;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};

use crate::{
    api::runtime::diagnostics::ConversionStage,
    native::{
        binding::{NativeFault, NativeOutput, NativeValue, storage::StorageUse},
        provider::{Callback, ProviderIndex},
        shared::{
            Shared, SharedField, SharedType, Snapshot, collections::SharedKey,
            projection::Projection,
        },
    },
    scalar::Scalar,
    vm::{Fault, dto::types::reference, native::NativeCtx},
};

use super::{Cursor, Return, callback, payload_type};

fn getter<P: SharedType>(
    index: &ProviderIndex,
    result: impl FnOnce(&mut Vec<StorageUse>) -> Option<Ty>,
    read: impl Fn(&Shared<P>, &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault>
    + Send
    + Sync
    + 'static,
) -> Option<Callback> {
    let mut storage = Vec::new();
    let signature = Signature {
        params: vec![payload_type::<Shared<P>>(index, &mut storage)?],
        result: result(&mut storage)?,
    };
    Some(callback(
        signature,
        Some(ReferenceAccess::Shared),
        storage,
        Arc::new(move |mut cx, bases| {
            let mut cursor = Cursor { bases, next: bases };
            let owner = cursor.snapshot::<P>(&mut cx)?;
            read(&owner, &mut cx).map_err(|error| match error.into_fault() {
                Fault::Cancelled => NativeFault::from(Fault::Cancelled),
                cause => NativeFault::from(ConversionStage::Output.failure(cause)),
            })
        }),
    ))
}

macro_rules! scalars {
    ($($ty:ty),+ $(,)?) => {$(
        impl Projection for $ty {
            fn prepare<P: SharedType>(
                index: &ProviderIndex,
                field: SharedField<P, Self>,
            ) -> Option<Callback> {
                getter(index, |_| Some(Ty::builtin(Self::TYPE)), move |owner, cx| {
                    (*field.select(owner)).finish(cx)
                })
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

impl Projection for String {
    fn prepare<P: SharedType>(
        index: &ProviderIndex,
        field: SharedField<P, Self>,
    ) -> Option<Callback> {
        getter(
            index,
            |_| Some(Ty::builtin(BuiltinType::String)),
            move |owner, cx| {
                let root = reference(cx.conversion().encode_str(field.select(owner), 0)?)?;
                Ok(NativeOutput::Value(NativeValue::Managed(root)))
            },
        )
    }
}

impl<T: SharedType> Projection for T {
    fn prepare<P: SharedType>(
        index: &ProviderIndex,
        field: SharedField<P, Self>,
    ) -> Option<Callback> {
        getter(
            index,
            |storage| payload_type::<Shared<T>>(index, storage),
            move |owner, cx| field.project(owner).finish(cx),
        )
    }
}

// Collection selectors already work for Rust callers. Keep them visible so
// installation reports an unsupported getter until script operations exist.
impl<T: Snapshot> Projection for Vec<T> {}

impl<T: Snapshot> Projection for Box<[T]> {}

impl<T: Snapshot> Projection for VecDeque<T> {}

impl<T: Snapshot, const N: usize> Projection for [T; N] {}

impl<K: SharedKey, V: Snapshot> Projection for HashMap<K, V> {}

impl<K: SharedKey, V: Snapshot> Projection for BTreeMap<K, V> {}

impl<K: SharedKey> Projection for HashSet<K> {}

impl<K: SharedKey> Projection for BTreeSet<K> {}
