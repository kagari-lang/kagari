//! Wire guards for executable collections and reserved fields.

use kagari_base::{
    decode_limits::{bounded_map, bounded_slice, bounded_unique_map, bounded_vec},
    identity::wire::PortableDefinitionRef,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::collections::BTreeMap;

pub const MAX_MODULES: usize = 1_024;
pub const MAX_TABLE_RECORDS: usize = 1_000_000;
pub const MAX_NESTED_RECORDS: usize = 4_096;

macro_rules! bounded_sequence_writers {
    ($(($name:ident, $limit:ident, $label:literal)),* $(,)?) => {
        $(
            pub(crate) fn $name<S: Serializer, T: Serialize>(
                values: &[T],
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                bounded_slice(values, serializer, $limit, $label)
            }
        )*
    };
}

bounded_sequence_writers!(
    (write_table, MAX_TABLE_RECORDS, "artifact table"),
    (write_nested, MAX_NESTED_RECORDS, "nested declaration"),
);

pub(crate) fn write_associated_type_map<S: Serializer, V: Serialize>(
    values: &BTreeMap<PortableDefinitionRef, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    bounded_map(values, serializer, MAX_NESTED_RECORDS, "associated type")
}

/// A reserved wire byte. It always encodes as zero; nonzero values are invalid.
#[derive(Default, Serialize)]
pub struct ReservedZero(u8);

impl<'de> Deserialize<'de> for ReservedZero {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match u8::deserialize(deserializer)? {
            0 => Ok(Self::default()),
            _ => Err(Error::custom("nonzero reserved wire byte")),
        }
    }
}

pub fn table<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(deserializer, MAX_TABLE_RECORDS, "artifact table")
}

pub fn nested<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(deserializer, MAX_NESTED_RECORDS, "nested declaration")
}

/// Decode up to [`MAX_NESTED_RECORDS`] unique portable associated-type references.
pub fn associated_type_map<'de, D, V>(
    deserializer: D,
) -> Result<BTreeMap<PortableDefinitionRef, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    bounded_unique_map(deserializer, MAX_NESTED_RECORDS, "associated type")
}

/// Postcard gives a sequence length hint only if that many bytes remain.
/// A bad first varint would fail at the codec if a visitor read an element.
#[cfg(test)]
pub(crate) fn excessive_sequence(count: usize) -> Vec<u8> {
    let mut bytes = postcard::to_allocvec(&count).unwrap();
    bytes.resize(bytes.len() + count, 0xff);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use postcard::{from_bytes, to_allocvec};

    #[test]
    fn declared_sequence_counts_preflight_before_elements() {
        #[derive(Debug, Deserialize)]
        struct Counts {
            #[serde(deserialize_with = "table")]
            _table: Vec<u8>,
            #[serde(deserialize_with = "nested")]
            _nested: Vec<u8>,
        }

        for (index, count) in [1_000_001usize, 4_097].into_iter().enumerate() {
            let mut bytes = vec![0; index];
            bytes.extend(to_allocvec(&count).unwrap());
            assert_eq!(
                from_bytes::<Counts>(&bytes).unwrap_err(),
                postcard::Error::DeserializeUnexpectedEnd
            );
            bytes.resize(bytes.len() + count, 0xff);
            assert_eq!(
                from_bytes::<Counts>(&bytes).unwrap_err(),
                postcard::Error::SerdeDeCustom
            );
        }
    }

    #[test]
    fn associated_type_map_keeps_key_layout_and_bounds_both_directions() {
        #[derive(Debug, Deserialize, Serialize)]
        struct Associated(
            #[serde(
                deserialize_with = "associated_type_map",
                serialize_with = "write_associated_type_map"
            )]
            BTreeMap<PortableDefinitionRef, u8>,
        );

        let bytes = to_allocvec(&BTreeMap::from([(3_u32, 7_u8)])).unwrap();
        let map: Associated = from_bytes(&bytes).unwrap();
        assert_eq!(map.0.len(), 1);
        let (key, value) = map.0.first_key_value().unwrap();
        assert_eq!((key.index(), *value), (3, 7));
        assert_eq!(to_allocvec(&map).unwrap(), bytes);

        // Same framing as the binary map, with valid keys in reverse order.
        let reversed = to_allocvec([(3u32, 7u8), (1, 8)].as_slice()).unwrap();
        let error = from_bytes::<Associated>(&reversed).unwrap_err();
        assert_eq!(error, postcard::Error::SerdeDeCustom);

        let oversized = (MAX_NESTED_RECORDS + 1) as u64;
        let error = from_bytes::<Associated>(&to_allocvec(&oversized).unwrap()).unwrap_err();
        assert_eq!(error, postcard::Error::SerdeDeCustom);

        let map = Associated(
            (0..oversized as u32)
                .map(|key| (from_bytes(&to_allocvec(&key).unwrap()).unwrap(), 7))
                .collect(),
        );
        let error = to_allocvec(&map).unwrap_err();
        assert_eq!(error, postcard::Error::SerdeSerCustom);
    }

    #[test]
    fn reserved_byte_accepts_and_serializes_only_zero() {
        let zero = from_bytes::<ReservedZero>(&[0]).unwrap();
        assert_eq!(to_allocvec(&zero).unwrap(), [0]);
        assert_eq!(to_allocvec(&ReservedZero::default()).unwrap(), [0]);
        let error = from_bytes::<ReservedZero>(&[1]).map(|_| ()).unwrap_err();
        assert_eq!(error, postcard::Error::SerdeDeCustom);
    }
}
