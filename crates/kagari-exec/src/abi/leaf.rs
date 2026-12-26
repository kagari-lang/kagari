//! Process-local scalar calls. Only reviewed, infallible functions that
//! cannot allocate, unwind, reenter or borrow Runtime state belong here.

use kagari_types::scalar::BuiltinType;
use std::ptr;

/// One immutable definition shared by the linker, interpreter and JIT.
/// The C entry belongs to this process and must never enter an artifact.
#[derive(Debug)]
pub struct Leaf {
    pub params: &'static [BuiltinType],
    pub result: BuiltinType,
    words: fn(&[u64]) -> Option<u64>,
    entry: fn() -> *const (),
}

impl PartialEq for Leaf {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self, other)
    }
}

impl Eq for Leaf {}

impl Leaf {
    /// Consume the linked prefix. Reject truncated or noncanonical inputs.
    pub fn evaluate(&self, words: &[u64]) -> Option<u64> {
        (self.words)(words)
    }

    /// Address of the C wrapper with this definition's exact signature.
    pub fn address(&self) -> *const () {
        (self.entry)()
    }
}

// Keep the concrete function item visible to both wrappers. Only floating
// inputs are used. The C ABI carries a bool result as a canonical u32.
macro_rules! leaf {
    ($name:ident = $operation:path, ($($arg:ident: $ty:ident),+) -> $out:ident) => {
        pub static $name: Leaf = Leaf {
            params: &[$(leaf!(kind $ty)),+],
            result: leaf!(kind $out),
            words: |input| {
                let [$($arg),+, ..] = input else { return None };
                let result: $out = $operation($(leaf!(read $ty $arg)),+);
                Some(leaf!(word $out result))
            },
            entry: || {
                extern "C" fn call($($arg: $ty),+) -> leaf!(abi $out) {
                    let result: $out = $operation($($arg),+);
                    leaf!(return $out result)
                }
                call as *const ()
            },
        };
    };
    (kind f32) => { BuiltinType::F32 };
    (kind f64) => { BuiltinType::F64 };
    (kind bool) => { BuiltinType::Bool };
    (read f32 $word:ident) => { f32::from_bits(u32::try_from(*$word).ok()?) };
    (read f64 $word:ident) => { f64::from_bits(*$word) };
    (word bool $value:ident) => { u64::from($value) };
    (word f32 $value:ident) => { u64::from($value.to_bits()) };
    (word f64 $value:ident) => { $value.to_bits() };
    (abi bool) => { u32 };
    (abi $float:ident) => { $float };
    (return bool $value:ident) => { u32::from($value) };
    (return $float:ident $value:ident) => { $value };
}

macro_rules! float_leaves {
    ($module:ident, $ty:ident) => {
        pub mod $module {
            use super::{BuiltinType, Leaf};

            leaf!(SIN = $ty::sin, (x: $ty) -> $ty);
            leaf!(COS = $ty::cos, (x: $ty) -> $ty);
            leaf!(TAN = $ty::tan, (x: $ty) -> $ty);
            leaf!(ASIN = $ty::asin, (x: $ty) -> $ty);
            leaf!(ATAN2 = $ty::atan2, (y: $ty, x: $ty) -> $ty);
            leaf!(IS_FINITE = $ty::is_finite, (x: $ty) -> bool);
        }
    };
}

float_leaves!(single, f32);
float_leaves!(double, f64);

#[cfg(test)]
mod tests {
    use super::{double, single};

    #[test]
    fn checked_prefix_rejects_invalid_words_without_reading_adjacent_slots() {
        let zero = u64::from((-0.0f32).to_bits());
        assert_eq!(single::ASIN.evaluate(&[zero, u64::MAX]), Some(zero));
        assert_eq!(single::ASIN.evaluate(&[zero | 1 << 32]), None);
        assert_eq!(double::ATAN2.evaluate(&[0]), None);
    }
}
