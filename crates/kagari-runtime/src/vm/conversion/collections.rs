//! Default owned collection codecs. Maps are arrays of ordinary key/value tuples.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    hash::{BuildHasher, Hash},
};

use kagari_types::ty::Ty;

use crate::{api::engine::registration::InstallError, vm::Fault};

use super::{
    ConversionValue,
    derive::{RecordFieldType, RecordRegistration},
    element::{Element, Read, Resolve, Types, Write},
    types::{Codec, Conversion, Decode, Encode, Reference},
};

fn array(item: Ty) -> Ty {
    Ty::array(Box::new(item))
}

// Only decoding needs destination ordering, hashing and a fresh hasher.
// Registration, typing and encoding all describe the same iterator item.
macro_rules! collection {
    ($container:ty, [$($arg:ident),+ $(; $hasher:ident)?], $item:ty) => {
        impl<$($arg: RecordFieldType),+ $(, $hasher)?> RecordFieldType for $container {
            fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
                registration.field::<$item>().map(array)
            }
        }

        impl<$($arg),+ $(, $hasher)?> Reference for $container {}

        impl<$($arg: Codec),+ $(, $hasher)?> Codec for $container {
            fn ty() -> Ty {
                array(<$item as Codec>::ty())
            }
        }

        impl<$($arg: Element),+ $(, $hasher)?> Resolve for $container {
            fn resolve(types: Types<'_>) -> Option<Ty> {
                <$item as Element>::element_type(types).map(array)
            }
        }

        impl<$($arg: Write),+ $(, $hasher)?> Encode for $container {
            fn encode(
                self,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<ConversionValue, Fault> {
                let item = <$item as Element>::checked(scope)?;
                scope.pack(item, self.into_iter(), depth, <$item as Write>::write)
            }
        }
    };
}

collection!(Vec<T>, [T], T);
collection!(Box<[T]>, [T], T);
collection!(VecDeque<T>, [T], T);
collection!(BTreeSet<T>, [T], T);
collection!(HashSet<T, S>, [T; S], T);
collection!(BTreeMap<K, V>, [K, V], (K, V));
collection!(HashMap<K, V, S>, [K, V; S], (K, V));

impl<T: Read> Decode for Vec<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.unpack(T::checked(scope)?, value, depth, T::read)
    }
}

impl<T: Read> Decode for Box<[T]> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        Vec::<T>::decode(value, scope, depth).map(Vec::into_boxed_slice)
    }
}

impl<T: Read> Decode for VecDeque<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        Vec::<T>::decode(value, scope, depth).map(Self::from)
    }
}

// Insert during the checked array walk. The walker polls cancellation and
// attaches the original element index to both read and insertion failures.
// Its unit output needs no second allocation for the decoded elements.
fn unique<C: Default, T: Read>(
    value: ConversionValue,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
    mut insert: impl FnMut(&mut C, T) -> Result<(), Fault>,
) -> Result<C, Fault> {
    let mut output = C::default();
    scope.unpack(T::checked(scope)?, value, depth, |child, scope, depth| {
        insert(&mut output, T::read(child, scope, depth)?)
    })?;
    Ok(output)
}

fn check_key<V>(previous: Option<V>) -> Result<(), Fault> {
    match previous {
        Some(_) => Err(Fault::ConversionDuplicateKey),
        None => Ok(()),
    }
}

fn check_element(inserted: bool) -> Result<(), Fault> {
    inserted
        .then_some(())
        .ok_or(Fault::ConversionDuplicateElement)
}

impl<T: Read + Ord> Decode for BTreeSet<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        unique(value, scope, depth, |set: &mut Self, item| {
            check_element(set.insert(item))
        })
    }
}

impl<T: Read + Eq + Hash, S: BuildHasher + Default> Decode for HashSet<T, S> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        unique(value, scope, depth, |set: &mut Self, item| {
            set.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
            check_element(set.insert(item))
        })
    }
}

impl<K: Read + Ord, V: Read> Decode for BTreeMap<K, V> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        unique(value, scope, depth, |map: &mut Self, (key, value)| {
            check_key(map.insert(key, value))
        })
    }
}

impl<K: Read + Eq + Hash, V: Read, S: BuildHasher + Default> Decode for HashMap<K, V, S> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        unique(value, scope, depth, |map: &mut Self, (key, value)| {
            map.try_reserve(1).map_err(|_| Fault::AllocationFailure)?;
            check_key(map.insert(key, value))
        })
    }
}
