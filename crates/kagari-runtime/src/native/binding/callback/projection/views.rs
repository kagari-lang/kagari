//! Install exact declarations for the readonly operations of each view.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    marker::PhantomData,
    sync::Arc,
};

use kagari_base::identity::ModuleIdentity;
use kagari_exec::declarations::reference::ReferenceAccess;
use kagari_types::{callable::Signature, language::binding, scalar::BuiltinType, ty::Ty};

use crate::{
    api::runtime::diagnostics::ConversionStage,
    native::{
        binding::{
            NativeFault, NativeOutput, NativeValue, ResultEncoding,
            arguments::ArgumentCursor,
            callback::{Input, Owned, Value, encoded_callback},
            storage::StorageUse,
        },
        provider::{Callback, ProviderIndex, ValueUses},
        shared::{
            Shared,
            collections::{
                SharedKey, SharedList, SharedMap, SharedSet, ViewPayload, ViewStorage,
                sources::{
                    ListView, MapView, SetView, SharedListSource, SharedMapSource, SharedSetSource,
                },
            },
            projection::{ViewMethod, ViewRegistration},
        },
    },
    scalar::Scalar,
    vm::{Fault, native::NativeCtx},
};

use super::{Element, Selection, conversion_error};

// Only the concrete view, its module and its element operations identify
// a script declaration. Several Rust list layouts share one view carrier.
macro_rules! collection {
    ([$($type:ident: $bound:path),+ $(; const $size:ident)?], $source:ty,
     $view:ty, $prepare:expr $(, $element:ty)?) => {
        impl<$($type: $bound),+ $(, const $size: usize)?> Element for $source {
            fn register(views: &mut Vec<ViewRegistration>) {
                views.push(ViewRegistration {
                    storage: ViewStorage::of::<$view>(),
                    prepare: $prepare,
                });
                $(<$element>::register(views);)?
            }

            fn result(
                index: &ProviderIndex,
                module: &ModuleIdentity,
                storage: &mut Vec<StorageUse>,
            ) -> Option<Ty> {
                let ty = index.view::<$view>(module)?;
                storage.push(StorageUse::resolved::<$view>(&ty)?);
                Some(ty)
            }

            fn emit(
                value: impl Selection<Self>,
                target: &Ty,
                cx: &mut NativeCtx<'_, '_>,
            ) -> Result<NativeValue, NativeFault> {
                let view = <$view>::from(value.retain());
                Ok(NativeValue::Managed(cx.alloc_view(target, view)?))
            }
        }
    };
}

collection!([T: Element], Vec<T>, SharedList<T>, list::<T>, T);
collection!([T: Element], Box<[T]>, SharedList<T>, list::<T>, T);
collection!([T: Element], VecDeque<T>, SharedList<T>, list::<T>, T);
collection!([T: Element; const N], [T; N], SharedList<T>, list::<T>, T);
collection!([K: Key, V: Element], HashMap<K, V>, SharedMap<K, V>, map::<K, V>, V);
collection!([K: Key, V: Element], BTreeMap<K, V>, SharedMap<K, V>, map::<K, V>, V);
collection!([T: Key], HashSet<T>, SharedSet<T>, set::<T>);
collection!([T: Key], BTreeSet<T>, SharedSet<T>, set::<T>);

collection!([C: SharedListSource<Item: Element>], ListView<C>,
    SharedList<C::Item>, list::<C::Item>, C::Item);
collection!([C: SharedMapSource<Key: Key, Value: Element>], MapView<C>,
    SharedMap<C::Key, C::Value>, map::<C::Key, C::Value>, C::Value);
collection!([C: SharedSetSource<Item: Key>], SetView<C>, SharedSet<C::Item>, set::<C::Item>);

// Reuse owned argument conversion, including the actor's string byte limit.
// SharedKey excludes custom hashing, comparison and interior mutation.
trait Key: SharedKey + Input<Self::Route, Staged = Self> {
    type Route;
}

impl<T: SharedKey + Scalar> Key for T {
    type Route = Value;
}

impl Key for String {
    type Route = Owned;
}

fn key<K: Key>(cx: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<K, NativeFault> {
    K::decode(cx, cursor)
        .map_err(|error| conversion_error(ConversionStage::Input { index: 1 }, error))
}

#[derive(Clone, Copy)]
enum Lookup {
    Get,
    Index,
}

struct Methods<'a, V> {
    index: &'a ProviderIndex,
    module: &'a ModuleIdentity,
    receiver: Ty,
    view: PhantomData<fn() -> V>,
}

impl<'a, V: ViewPayload> Methods<'a, V> {
    fn new(index: &'a ProviderIndex, module: &'a ModuleIdentity) -> Option<Self> {
        Some(Self {
            index,
            module,
            receiver: index.view::<V>(module)?,
            view: PhantomData,
        })
    }

    fn method(
        &self,
        argument: Option<Ty>,
        result: Ty,
        encoding: ResultEncoding,
        mut uses: ValueUses,
        read: impl Fn(
            &V,
            &mut NativeCtx<'_, '_>,
            &mut ArgumentCursor,
        ) -> Result<NativeOutput, NativeFault>
        + Send
        + Sync
        + 'static,
    ) -> Option<Callback> {
        uses.storage
            .push(StorageUse::resolved::<V>(&self.receiver)?);
        let mut params = vec![self.receiver.clone()];
        params.extend(argument);
        Some(encoded_callback(
            Signature { params, result },
            Some(ReferenceAccess::Shared),
            uses,
            encoding,
            Arc::new(move |mut cx, bases| {
                let mut cursor = ArgumentCursor::new(bases);
                let view = cursor.retain::<V>(&mut cx)?;
                read(&view, &mut cx, &mut cursor)
            }),
        ))
    }

    fn size<T: Scalar>(&self, name: &'static str, read: fn(&V) -> T) -> Option<ViewMethod> {
        let callback = self.method(
            None,
            Ty::builtin(T::TYPE),
            ResultEncoding::Direct,
            ValueUses::default(),
            move |view, _, _| {
                Ok(NativeOutput::Value(NativeValue::Scalar(
                    read(view).encode(),
                )))
            },
        )?;
        Some(ViewMethod::Inherent(name, callback))
    }

    fn contains<K: Key>(&self, name: &'static str, test: fn(&V, &K) -> bool) -> Option<ViewMethod> {
        let mut uses = ValueUses::default();
        let callback = self.method(
            Some(K::ty(self.index, &mut uses)?),
            Ty::builtin(BuiltinType::Bool),
            ResultEncoding::Direct,
            uses,
            move |view, cx, cursor| {
                let found = test(view, &key::<K>(cx, cursor)?);
                Ok(NativeOutput::Value(NativeValue::Scalar(found.encode())))
            },
        )?;
        Some(ViewMethod::Inherent(name, callback))
    }

    fn lookup<K: Key, T: Element>(
        &self,
        mode: Lookup,
        get: fn(&V, &K) -> Option<Shared<T>>,
    ) -> Option<ViewMethod> {
        let mut uses = ValueUses::default();
        let target = T::result(self.index, self.module, &mut uses.storage)?;
        let (result, encoding) = match mode {
            Lookup::Get => (binding::option(target.clone()), ResultEncoding::Option),
            Lookup::Index => (target.clone(), ResultEncoding::Direct),
        };
        let callback = self.method(
            Some(K::ty(self.index, &mut uses)?),
            result,
            encoding,
            uses,
            move |view, cx, cursor| {
                let item = get(view, &key::<K>(cx, cursor)?);
                let value = item
                    .map(|item| T::emit(item, &target, cx))
                    .transpose()
                    .map_err(|error| conversion_error(ConversionStage::Output, error))?;
                // Missing indices trap at the script expression, outside output conversion.
                match mode {
                    Lookup::Get => Ok(NativeOutput::Option(value)),
                    Lookup::Index => Ok(NativeOutput::Value(
                        value.ok_or(Fault::ArrayIndexOutOfBounds)?,
                    )),
                }
            },
        )?;
        Some(match mode {
            Lookup::Get => ViewMethod::Inherent("get", callback),
            Lookup::Index => ViewMethod::Index(callback),
        })
    }
}

fn list<T: Element>(index: &ProviderIndex, module: &ModuleIdentity) -> Option<Vec<ViewMethod>> {
    let methods = Methods::<SharedList<T>>::new(index, module)?;
    let get = |list: &SharedList<T>, index: &u64| list.get(*index);
    Some(vec![
        methods.size("len", SharedList::len)?,
        methods.size("is_empty", SharedList::is_empty)?,
        methods.lookup(Lookup::Get, get)?,
        methods.lookup(Lookup::Index, get)?,
    ])
}

fn map<K: Key, V: Element>(
    index: &ProviderIndex,
    module: &ModuleIdentity,
) -> Option<Vec<ViewMethod>> {
    let methods = Methods::<SharedMap<K, V>>::new(index, module)?;
    Some(vec![
        methods.size("len", SharedMap::len)?,
        methods.size("is_empty", SharedMap::is_empty)?,
        methods.lookup(Lookup::Get, SharedMap::get)?,
        methods.contains("contains_key", SharedMap::contains_key)?,
    ])
}

fn set<T: Key>(index: &ProviderIndex, module: &ModuleIdentity) -> Option<Vec<ViewMethod>> {
    let methods = Methods::<SharedSet<T>>::new(index, module)?;
    Some(vec![
        methods.size("len", SharedSet::len)?,
        methods.size("is_empty", SharedSet::is_empty)?,
        methods.contains("contains", SharedSet::contains)?,
    ])
}
