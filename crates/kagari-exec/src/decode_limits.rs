//! Wire guards for executable collections and reserved fields.

use kagari_base::{
    decode_limits::{bounded_map, bounded_slice, bounded_unique_map, bounded_vec},
    identity::wire::PortableDefinitionRef,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::collections::BTreeMap;

pub const MAX_MODULES: usize = 1_024;
pub const MAX_FUNCTIONS: usize = 65_536;
pub const MAX_INSTRUCTIONS: usize = 1_000_000;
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
    (write_functions, MAX_FUNCTIONS, "function"),
    (write_instructions, MAX_INSTRUCTIONS, "instruction"),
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

pub fn functions<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(deserializer, MAX_FUNCTIONS, "function")
}

pub fn instructions<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(deserializer, MAX_INSTRUCTIONS, "instruction")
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

#[cfg(test)]
mod tests {
    use super::*;
    use bincode::Options;

    #[test]
    fn declared_sequence_counts_preflight_before_elements() {
        #[derive(Debug, Deserialize)]
        struct Counts {
            #[serde(deserialize_with = "functions")]
            _functions: Vec<u8>,
            #[serde(deserialize_with = "instructions")]
            _instructions: Vec<u8>,
            #[serde(deserialize_with = "table")]
            _table: Vec<u8>,
            #[serde(deserialize_with = "nested")]
            _nested: Vec<u8>,
        }

        for (index, (count, expected)) in [
            (65_537_u64, "function count limit exceeded"),
            (1_000_001, "instruction count limit exceeded"),
            (1_000_001, "artifact table count limit exceeded"),
            (4_097, "nested declaration count limit exceeded"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut bytes = vec![0; index * 8]; // Empty preceding sequences.
            bytes.extend_from_slice(&count.to_le_bytes());
            let error = bincode::DefaultOptions::new()
                .with_fixint_encoding()
                .deserialize::<Counts>(&bytes)
                .unwrap_err();
            assert_eq!(error.to_string(), expected);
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

        let options = bincode::DefaultOptions::new().with_fixint_encoding();
        let bytes = options.serialize(&BTreeMap::from([(3_u32, 7_u8)])).unwrap();
        let map: Associated = options.deserialize(&bytes).unwrap();
        assert_eq!(map.0.len(), 1);
        let (key, value) = map.0.first_key_value().unwrap();
        assert_eq!((key.index(), *value), (3, 7));
        assert_eq!(options.serialize(&map).unwrap(), bytes);

        // Same framing as the binary map, with valid keys in reverse order.
        let reversed = options.serialize([(3u32, 7u8), (1, 8)].as_slice()).unwrap();
        let error = options.deserialize::<Associated>(&reversed).unwrap_err();
        assert_eq!(error.to_string(), "unordered associated type key");

        let oversized = (MAX_NESTED_RECORDS + 1) as u64;
        let error = options
            .deserialize::<Associated>(&oversized.to_le_bytes())
            .unwrap_err();
        assert_eq!(error.to_string(), "associated type count limit exceeded");

        let map = Associated(
            (0..oversized as u32)
                .map(|key| (options.deserialize(&key.to_le_bytes()).unwrap(), 7))
                .collect(),
        );
        let error = options.serialize(&map).unwrap_err();
        assert_eq!(error.to_string(), "associated type count limit exceeded");
    }

    #[test]
    fn reserved_byte_accepts_and_serializes_only_zero() {
        let zero = bincode::deserialize::<ReservedZero>(&[0]).unwrap();
        assert_eq!(bincode::serialize(&zero).unwrap(), [0]);
        assert_eq!(bincode::serialize(&ReservedZero::default()).unwrap(), [0]);
        let error = bincode::deserialize::<ReservedZero>(&[1])
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.to_string(), "nonzero reserved wire byte");
    }
}
