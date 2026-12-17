//! By-value execution carriers for verified nominal applications.
//! These describe transient results and arguments. Heap storage is separate.

use super::EnumLayout;
use crate::abi::representation::valid_scalar_bits;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

/// One complete scalar group at the current transport bound. Its width
/// travels with the value, including when the elements are SSA names and
/// no longer consecutive. Ordinary scalar slots need no group descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarGroup<T> {
    Two([T; 2]),
    Three([T; 3]),
}

impl<T> ScalarGroup<T> {
    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Two(values) => values,
            Self::Three(values) => values,
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Two(values) => values,
            Self::Three(values) => values,
        }
    }

    pub fn width(&self) -> usize {
        self.as_slice().len()
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> ScalarGroup<U> {
        match self {
            Self::Two(values) => ScalarGroup::Two(values.map(f)),
            Self::Three(values) => ScalarGroup::Three(values.map(f)),
        }
    }
}

/// Closed logical type and component order for a transient value.
/// The tuple fields are in declaration order. The enum begins with a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupLayout {
    Tuple(ScalarGroup<BuiltinType>),
    Enum(WideEnum),
}

impl GroupLayout {
    /// Tuple members have already passed structural verification.
    /// A cell, reference or nested aggregate needs its own placement proof.
    pub fn tuple(fields: &[Ty]) -> Option<Self> {
        let scalar = |ty: &Ty| match ty.kind() {
            TyKind::Builtin(BuiltinType::String | BuiltinType::Never) => None,
            TyKind::Builtin(ty) => Some(*ty),
            _ => None,
        };
        Some(Self::Tuple(match fields {
            [a, b] => ScalarGroup::Two([scalar(a)?, scalar(b)?]),
            [a, b, c] => ScalarGroup::Three([scalar(a)?, scalar(b)?, scalar(c)?]),
            _ => return None,
        }))
    }

    pub fn types(self) -> ScalarGroup<BuiltinType> {
        match self {
            Self::Tuple(fields) => fields,
            Self::Enum(shape) => ScalarGroup::Two([BuiltinType::U64, shape.integer]),
        }
    }

    pub fn width(self) -> usize {
        self.types().width()
    }

    /// Check the complete value at the start of a bank or native result
    /// area. No component beyond the declared width belongs to this value.
    #[inline]
    pub fn read(self, src: &[u64]) -> Option<ScalarGroup<u64>> {
        Some(match self {
            Self::Enum(shape) => {
                let pair = *src.first_chunk()?;
                if !shape.valid(pair) {
                    return None;
                }
                ScalarGroup::Two(pair)
            }
            Self::Tuple(fields) => {
                let words = match fields {
                    ScalarGroup::Two(_) => ScalarGroup::Two(*src.first_chunk()?),
                    ScalarGroup::Three(_) => ScalarGroup::Three(*src.first_chunk()?),
                };
                for (&ty, &bits) in fields.as_slice().iter().zip(words.as_slice()) {
                    if !valid_scalar_bits(ty, bits) {
                        return None;
                    }
                }
                words
            }
        })
    }
}

/// A scalar ordinal and a full-width integer payload. The payload is
/// zero whenever the active variant has no field. Every bit pattern,
/// including zero, remains available to an inhabited integer field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WideEnum {
    count: u32,
    active: Payload,
    integer: BuiltinType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payload {
    All,
    One(u32),
}

impl WideEnum {
    /// Select homogeneous wide fields with either one payload-bearing
    /// variant or a payload on every variant. The application must have
    /// passed nominal, substitution and field validation already.
    pub fn derive(
        layout: &EnumLayout,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let mut integer = None;
        let mut populated = 0;
        let mut last = 0;
        for (index, variant) in layout.variants.iter().enumerate() {
            cancel.check()?;
            match variant.payload.as_slice() {
                [] => {}
                [ty] => {
                    let TyKind::Builtin(ty @ (BuiltinType::I64 | BuiltinType::U64)) = ty.kind()
                    else {
                        return Ok(None);
                    };
                    if integer.replace(*ty).is_some_and(|prior| prior != *ty) {
                        return Ok(None);
                    }
                    populated += 1;
                    last = index;
                }
                _ => return Ok(None),
            }
        }
        let Some(integer) = integer else {
            return Ok(None);
        };
        let count = layout.variants.len();
        let active = if populated == count {
            Payload::All
        } else if populated == 1 {
            Payload::One(last as u32)
        } else {
            return Ok(None);
        };
        Ok(Some(Self {
            count: count as u32,
            active,
            integer,
        }))
    }

    /// Whether the validated alternative carries an integer, including zero.
    pub fn has_payload(self, tag: u16) -> bool {
        match self.active {
            Payload::All => true,
            Payload::One(active) => u32::from(tag) == active,
        }
    }

    /// Check both words before publishing a successful native result.
    fn valid(self, [tag, value]: [u64; 2]) -> bool {
        tag < u64::from(self.count)
            && match self.active {
                Payload::All => true,
                Payload::One(active) => tag == u64::from(active) || value == 0,
            }
    }
}
