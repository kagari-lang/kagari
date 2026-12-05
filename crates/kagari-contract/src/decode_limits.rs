//! Wire guards for executable collections and reserved fields.

use kagari_common::{
    decode_limits::{bounded_unique_map, bounded_vec},
    identity::wire::PortableDefinitionRef,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::collections::BTreeMap;

pub const MAX_MODULES: usize = 1_024;
pub const MAX_FUNCTIONS: usize = 65_536;
pub const MAX_INSTRUCTIONS: usize = 1_000_000;
pub const MAX_TABLE_RECORDS: usize = 1_000_000;
pub const MAX_NESTED_RECORDS: usize = 4_096;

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

pub fn modules<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(deserializer, MAX_MODULES, "module")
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

pub fn operands<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(deserializer, MAX_NESTED_RECORDS, "instruction operand")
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

/// Decode up to [`MAX_NESTED_RECORDS`] unique numeric slot indices.
pub fn slot_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<usize, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    bounded_unique_map(deserializer, MAX_NESTED_RECORDS, "slot")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bincode::Options;

    #[test]
    fn declared_sequence_counts_preflight_before_elements() {
        #[derive(Debug, Deserialize)]
        struct Counts {
            #[serde(deserialize_with = "modules")]
            _modules: Vec<u8>,
            #[serde(deserialize_with = "functions")]
            _functions: Vec<u8>,
            #[serde(deserialize_with = "instructions")]
            _instructions: Vec<u8>,
            #[serde(deserialize_with = "table")]
            _table: Vec<u8>,
            #[serde(deserialize_with = "nested")]
            _nested: Vec<u8>,
            #[serde(deserialize_with = "operands")]
            _operands: Vec<u8>,
        }

        for (index, (count, expected)) in [
            (1_025_u64, "module count limit exceeded"),
            (65_537, "function count limit exceeded"),
            (1_000_001, "instruction count limit exceeded"),
            (1_000_001, "artifact table count limit exceeded"),
            (4_097, "nested declaration count limit exceeded"),
            (4_097, "instruction operand count limit exceeded"),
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
    fn map_hooks_keep_wire_key_layout_and_count_bounds() {
        #[derive(Debug, Deserialize)]
        struct Maps {
            #[serde(deserialize_with = "associated_type_map")]
            associated: BTreeMap<PortableDefinitionRef, u8>,
            #[serde(deserialize_with = "slot_map")]
            slots: BTreeMap<usize, u8>,
        }

        let options = bincode::DefaultOptions::new().with_fixint_encoding();
        // Both maps have one entry; their keys encode as u32 and u64 respectively.
        let bytes = options
            .serialize(&(
                BTreeMap::from([(3_u32, 7_u8)]),
                BTreeMap::from([(5_u64, 9_u8)]),
            ))
            .unwrap();
        let maps: Maps = options.deserialize(&bytes).unwrap();
        assert_eq!(maps.associated.len(), 1);
        let (key, value) = maps.associated.first_key_value().unwrap();
        assert_eq!((key.index(), *value), (3, 7));
        assert_eq!(maps.slots, BTreeMap::from([(5, 9)]));

        let oversized = 4_097_u64;
        let error = options
            .deserialize::<Maps>(&oversized.to_le_bytes())
            .unwrap_err();
        assert_eq!(error.to_string(), "associated type count limit exceeded");
        let bytes = options.serialize(&(0_u64, oversized)).unwrap();
        let error = options.deserialize::<Maps>(&bytes).unwrap_err();
        assert_eq!(error.to_string(), "slot count limit exceeded");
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
