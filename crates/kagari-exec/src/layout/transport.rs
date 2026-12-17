//! By-value execution carriers for verified nominal applications.
//! These describe transient results and arguments. Heap storage is separate.

use super::EnumLayout;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{scalar::BuiltinType, ty::TyKind};

/// A scalar ordinal and a full-width integer payload. The payload is
/// zero whenever the active variant has no field. Every bit pattern,
/// including zero, remains available to an inhabited integer field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScalarPair {
    count: u32,
    active: Payload,
    integer: BuiltinType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payload {
    All,
    One(u32),
}

impl ScalarPair {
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

    /// The declared payload type at every nonempty alternative.
    pub fn integer(self) -> BuiltinType {
        self.integer
    }

    /// Whether the validated alternative carries an integer, including zero.
    pub fn has_payload(self, tag: u16) -> bool {
        match self.active {
            Payload::All => true,
            Payload::One(active) => u32::from(tag) == active,
        }
    }

    /// Check both words before publishing a successful native result.
    pub fn valid(self, [tag, value]: [u64; 2]) -> bool {
        tag < u64::from(self.count)
            && match self.active {
                Payload::All => true,
                Payload::One(active) => tag == u64::from(active) || value == 0,
            }
    }
}
