//! Mathematical bounds on successful integer operations. i128 covers
//! both 64-bit domains independently. A large unsigned product can still
//! exceed the analysis domain and leaves its original check intact.
use super::OverflowCheck;
use kagari_types::{
    arithmetic::{
        IntegerBinaryOp::{self, Add, Div, Mul, Rem, Sub},
        OverflowPolicy,
    },
    scalar::IntegerType,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub const UNKNOWN: Self = Self {
        lo: i64::MIN as i128,
        hi: u64::MAX as i128,
    };
    pub const LENGTH: Self = Self {
        lo: 0,
        hi: u32::MAX as i128,
    };

    pub fn exact(n: i128) -> Self {
        Self { lo: n, hi: n }
    }

    pub fn domain(ty: IntegerType) -> Self {
        let (lo, hi) = ty.bounds();
        Self { lo, hi }
    }

    pub fn single(self) -> Option<i128> {
        (self.lo == self.hi).then_some(self.lo)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    pub fn restrict(self, domain: Self) -> Self {
        let lo = self.lo.max(domain.lo);
        let hi = self.hi.min(domain.hi);
        if lo <= hi { Self { lo, hi } } else { domain }
    }

    pub fn inside(self, domain: Self) -> bool {
        self.lo <= self.hi && self.lo >= domain.lo && self.hi <= domain.hi
    }

    /// Endpoints before applying the arithmetic policy.
    pub fn arithmetic(self, op: IntegerBinaryOp, rhs: Self) -> Option<Self> {
        Some(match op {
            Add => Self {
                lo: self.lo.checked_add(rhs.lo)?,
                hi: self.hi.checked_add(rhs.hi)?,
            },
            Sub => Self {
                lo: self.lo.checked_sub(rhs.hi)?,
                hi: self.hi.checked_sub(rhs.lo)?,
            },
            Mul => {
                let corners = [
                    self.lo.checked_mul(rhs.lo)?,
                    self.lo.checked_mul(rhs.hi)?,
                    self.hi.checked_mul(rhs.lo)?,
                    self.hi.checked_mul(rhs.hi)?,
                ];
                Self {
                    lo: *corners.iter().min()?,
                    hi: *corners.iter().max()?,
                }
            }
            Div | Rem => return None,
        })
    }

    /// Over a single nonnegative word or a single strictly negative
    /// word of mathematical results, only the opposite signed half can
    /// overflow. Exclude zero on the negative side and all second wraps.
    pub(super) fn overflow(self, domain: Self) -> OverflowCheck {
        if self.inside(domain) {
            return OverflowCheck::Fits;
        }
        if domain.lo < 0 && self.lo <= self.hi {
            let modulus = domain.hi - domain.lo + 1;
            if self.lo >= 0 && self.hi < modulus {
                return OverflowCheck::RejectNegative;
            }
            if self.hi < 0 && self.lo >= -modulus {
                return OverflowCheck::RejectNonnegative;
            }
        }
        OverflowCheck::Full
    }

    /// Wrapping can make either endpoint reachable. A checked exit
    /// continues only with a representable result.
    pub(super) fn result(self, domain: Self, policy: OverflowPolicy) -> Self {
        if policy == OverflowPolicy::Wrapping && !self.inside(domain) {
            domain
        } else {
            self.restrict(domain)
        }
    }

    pub(super) fn remainder(self, rhs: Self) -> Self {
        let bound = rhs.hi.abs().max(rhs.lo.abs()).saturating_sub(1).max(0);
        Self {
            lo: self.lo.min(0).max(-bound),
            hi: self.hi.max(0).min(bound),
        }
    }
}
