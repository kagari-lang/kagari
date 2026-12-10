//! Source construction and matching shapes for enum variants.

use kagari_base::{
    decode_limits::{bounded_slice, bounded_vec},
    identifier::is_identifier,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;

/// Maximum number of labels on a named enum variant.
pub const MAX_VARIANT_LABELS: usize = 4_096;

/// Labels of a named variant follow logical payload order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VariantShape {
    #[default]
    Positional,
    Named(
        #[serde(
            deserialize_with = "variant_labels",
            serialize_with = "write_variant_labels"
        )]
        Vec<String>,
    ),
}

impl VariantShape {
    pub fn labels(&self) -> Option<&[String]> {
        match self {
            Self::Positional => None,
            Self::Named(labels) => Some(labels),
        }
    }

    pub fn valid_for(&self, arity: usize) -> bool {
        self.labels().is_none_or(|labels| {
            let mut seen = HashSet::new();
            labels.len() == arity
                && labels.len() <= MAX_VARIANT_LABELS
                && labels
                    .iter()
                    .all(|name| is_identifier(name) && seen.insert(name))
        })
    }
}

fn variant_labels<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    bounded_vec(deserializer, MAX_VARIANT_LABELS, "variant label")
}

fn write_variant_labels<S: Serializer>(
    values: &[String],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    bounded_slice(values, serializer, MAX_VARIANT_LABELS, "variant label")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::value::{Error, SeqDeserializer};
    use std::iter::repeat_n;

    #[test]
    fn named_variant_labels_are_bounded_before_element_decode() {
        let at_limit = SeqDeserializer::<_, Error>::new(repeat_n("label", MAX_VARIANT_LABELS));
        assert_eq!(variant_labels(at_limit).unwrap().len(), MAX_VARIANT_LABELS);

        let oversized = SeqDeserializer::<_, Error>::new(repeat_n(false, MAX_VARIANT_LABELS + 1));
        let error = variant_labels(oversized).unwrap_err();
        assert_eq!(error.to_string(), "variant label count limit exceeded");
    }
}
