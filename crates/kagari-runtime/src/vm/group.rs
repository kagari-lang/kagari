//! Transient carriers preserve the distinction between a vacant reference
//! component and a group with no reference bank. A copied slot is never a root.
//! The original frame or outgoing window remains live until the last store.

use kagari_exec::{
    abi::representation::valid_scalar_bits,
    layout::transport::{GroupLayout, ScalarGroup},
};

use kagari_types::scalar::BuiltinType;

use crate::heap::GcSlot;

/// Preserve the three-word payload bound for every return.
#[derive(Clone, Copy)]
pub(super) enum GroupValue {
    Pair([u64; 2]),
    Triple([u64; 3]),
    RootOne([u64; 1], GcSlot),
    RootTwo([u64; 2], GcSlot),
}

impl GroupValue {
    /// Check the complete selected shape before touching any destination.
    /// Construct the checked carrier directly. Returning an intermediate
    /// scalar group spills the whole reply before the VM can commit it.
    #[inline(always)]
    pub(super) fn read(
        shape: GroupLayout,
        scalars: &[u64],
        root: impl FnOnce() -> GcSlot,
    ) -> Option<Self> {
        Some(match shape {
            GroupLayout::Enum(layout) => {
                let pair = *scalars.first_chunk()?;
                if !layout.valid(pair) {
                    return None;
                }
                Self::Pair(pair)
            }
            GroupLayout::Nested { outer, inner } => {
                let words @ [tag, child, bits] = *scalars.first_chunk()?;
                let valid = match outer.nested_width(tag)? {
                    0 => child == 0 && bits == 0,
                    1 => child == 0,
                    2 => inner.valid([child, bits]),
                    _ => return None,
                };
                if !valid {
                    return None;
                }
                Self::Triple(words)
            }
            GroupLayout::Tuple(fields) => match fields {
                ScalarGroup::One(_) => return None,
                ScalarGroup::Two(types) => Self::Pair(tuple_words(types, scalars)?),
                ScalarGroup::Three(types) => Self::Triple(tuple_words(types, scalars)?),
            },
            GroupLayout::RootTuple { scalar, .. } => {
                let &bits = scalars.first()?;
                let root = root();
                if root.is_inline() || root.is_null() || !valid_scalar_bits(scalar, bits) {
                    return None;
                }
                Self::RootOne([bits], root)
            }
            GroupLayout::RootEnum { scalar, root_tag } => {
                let pair @ [tag, bits] = *scalars.first_chunk()?;
                let root = root();
                let valid = if tag == u64::from(root_tag) {
                    !root.is_null() && !root.is_inline() && bits == 0
                } else {
                    tag <= 1 && root.is_null() && valid_scalar_bits(scalar, bits)
                };
                if !valid {
                    return None;
                }
                Self::RootTwo(pair, root)
            }
        })
    }

    #[inline]
    pub(super) fn root(&self) -> Option<GcSlot> {
        match self {
            Self::Pair(_) | Self::Triple(_) => None,
            Self::RootOne(_, root) | Self::RootTwo(_, root) => Some(*root),
        }
    }

    #[inline]
    pub(super) fn as_slice(&self) -> &[u64] {
        match self {
            Self::RootOne(words, _) => words,
            Self::Pair(words) | Self::RootTwo(words, _) => words,
            Self::Triple(words) => words,
        }
    }

    #[inline]
    pub(super) fn width(&self) -> usize {
        self.as_slice().len()
    }

    #[inline(always)]
    pub(super) fn write_scalars(self, dst: &mut [u64]) {
        match self {
            Self::RootOne([word], _) => dst[0] = word,
            Self::Pair(pair) | Self::RootTwo(pair, _) => {
                *dst.first_chunk_mut().expect("pair destination") = pair
            }
            Self::Triple(triple) => *dst.first_chunk_mut().expect("triple destination") = triple,
        }
    }
}

// Validate each declared field once, before forming a reply. The matching
// array lengths avoid dynamic slice bounds and a temporary carrier.
#[inline]
fn tuple_words<const N: usize>(types: [BuiltinType; N], src: &[u64]) -> Option<[u64; N]> {
    let words = *src.first_chunk::<N>()?;
    for i in 0..N {
        if !valid_scalar_bits(types[i], words[i]) {
            return None;
        }
    }
    Some(words)
}
