//! Serde preflight for bounded collections.

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as DecodeError, MapAccess, SeqAccess, Visitor},
    ser::Error as EncodeError,
};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    marker::PhantomData,
};

/// Check a sequence's limit before the serializer writes its length or elements.
pub fn bounded_slice<S, T>(
    values: &[T],
    serializer: S,
    limit: usize,
    label: &'static str,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
{
    if values.len() > limit {
        return Err(EncodeError::custom(format!("{label} count limit exceeded")));
    }
    values.serialize(serializer)
}

/// A sorted map already has unique keys. Check the shared wire count before writing it.
pub fn bounded_map<S, K, V>(
    values: &BTreeMap<K, V>,
    serializer: S,
    limit: usize,
    label: &'static str,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    K: Serialize,
    V: Serialize,
{
    if values.len() > limit {
        return Err(EncodeError::custom(format!("{label} count limit exceeded")));
    }
    values.serialize(serializer)
}

/// Decode at most `limit` elements, using `label` in count errors.
///
/// An oversized length hint is rejected before reading any elements. The limit
/// is also enforced while streaming sequences without a reliable length hint.
pub fn bounded_vec<'de, D, T>(
    deserializer: D,
    limit: usize,
    label: &'static str,
) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Bounded<T> {
        limit: usize,
        label: &'static str,
        marker: PhantomData<T>,
    }

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Bounded<T> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "at most {} {}", self.limit, self.label)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
            if sequence.size_hint().is_some_and(|count| count > self.limit) {
                return Err(DecodeError::custom(format!(
                    "{} count limit exceeded",
                    self.label
                )));
            }
            let mut elements = Vec::new();
            while let Some(element) = sequence.next_element()? {
                if elements.len() >= self.limit {
                    return Err(DecodeError::custom(format!(
                        "{} count limit exceeded",
                        self.label
                    )));
                }
                elements.try_reserve(1).map_err(DecodeError::custom)?;
                elements.push(element);
            }
            Ok(elements)
        }
    }

    deserializer.deserialize_seq(Bounded {
        limit,
        label,
        marker: PhantomData,
    })
}

/// Decode at most `limit` distinct entries, using `label` in count and key errors.
///
/// An oversized length hint is rejected before reading any keys or values. While
/// streaming, reject excess entries and repeated keys before reading the value.
/// Canonical binary maps also require increasing keys. Text maps are unordered.
pub fn bounded_unique_map<'de, D, K, V>(
    deserializer: D,
    limit: usize,
    label: &'static str,
) -> Result<BTreeMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: Deserialize<'de> + Ord,
    V: Deserialize<'de>,
{
    struct BoundedMap<K, V> {
        ordered: bool,
        limit: usize,
        label: &'static str,
        marker: PhantomData<(K, V)>,
    }

    impl<'de, K: Deserialize<'de> + Ord, V: Deserialize<'de>> Visitor<'de> for BoundedMap<K, V> {
        type Value = BTreeMap<K, V>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                formatter,
                "a {} map with at most {} unique keys",
                self.label, self.limit
            )
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let count_error =
                || DecodeError::custom(format!("{} count limit exceeded", self.label));
            if map.size_hint().is_some_and(|count| count > self.limit) {
                return Err(count_error());
            }
            let mut entries = BTreeMap::new();
            while let Some(key) = map.next_key()? {
                if entries.len() >= self.limit {
                    return Err(count_error());
                }
                if self.ordered
                    && entries
                        .last_key_value()
                        .is_some_and(|(last, _)| last > &key)
                {
                    return Err(DecodeError::custom(format!("unordered {} key", self.label)));
                }
                match entries.entry(key) {
                    Entry::Vacant(entry) => {
                        entry.insert(map.next_value()?);
                    }
                    Entry::Occupied(_) => {
                        return Err(DecodeError::custom(format!("duplicate {} key", self.label)));
                    }
                }
            }
            Ok(entries)
        }
    }

    let ordered = !deserializer.is_human_readable();
    deserializer.deserialize_map(BoundedMap {
        ordered,
        limit,
        label,
        marker: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bincode::Options;

    #[test]
    fn declared_map_count_preflights_before_entries() {
        let bytes = 3_u64.to_le_bytes();
        let options = bincode::DefaultOptions::new().with_fixint_encoding();
        let mut deserializer = bincode::Deserializer::from_slice(&bytes, options);
        let error = bounded_unique_map::<_, u16, u8>(&mut deserializer, 2, "test map").unwrap_err();
        assert_eq!(error.to_string(), "test map count limit exceeded");
    }

    #[test]
    fn sequence_without_length_hint_enforces_limit() {
        let decode = |input: &str| {
            bounded_vec::<_, u8>(
                &mut serde_json::Deserializer::from_str(input),
                2,
                "test sequence",
            )
        };
        assert_eq!(decode("[7,9]").unwrap(), [7, 9]);
        let error = decode("[7,9,1]").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("test sequence count limit exceeded")
        );
    }

    #[test]
    fn map_without_length_hint_checks_limit_and_keys_before_values() {
        let decode = |input: &str| {
            bounded_unique_map::<_, u16, u8>(
                &mut serde_json::Deserializer::from_str(input),
                2,
                "test map",
            )
        };
        assert_eq!(
            decode(r#"{"2":9,"1":7}"#).unwrap(),
            BTreeMap::from([(1, 7), (2, 9)])
        );
        for (input, expected) in [
            (r#"{"1":7,"2":9,"3":null}"#, "test map count limit exceeded"),
            (r#"{"1":7,"1":null}"#, "duplicate test map key"),
        ] {
            let error = decode(input).unwrap_err();
            assert!(error.to_string().starts_with(expected));
        }
    }
}
