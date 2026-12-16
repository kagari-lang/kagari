//! Physical choices for an already projected dense signed I32 selection.
//! The data symbol and byte order belong to the emitting target.

use super::check_cancel;
use crate::diagnostic::BackendCompileError;
use kagari_base::cancellation::CancellationToken;

/// A column fitting one 64-bit register. Lane zero occupies the low bits.
#[derive(Clone, Copy)]
pub struct Packed {
    pub width: u32,
    pub bits: u64,
    pub signed: bool,
}

impl Packed {
    /// Choose a power-of-two lane width only if every value fits.
    pub fn encode(values: &[i32]) -> Option<Self> {
        if !(2..=64).contains(&values.len()) {
            return None;
        }
        let width = u64::BITS / values.len().next_power_of_two() as u32;
        let signed = values.iter().any(|&v| v < 0);
        let mask = (1_i64 << width) - 1;
        let mut bits = 0;
        for (i, &word) in values.iter().enumerate() {
            let v = i64::from(word);
            if v < -(1_i64 << (width - 1)) || v > (mask >> u32::from(signed)) {
                return None;
            }
            bits |= ((v & mask) as u64) << (i as u32 * width);
        }
        Some(Self {
            width,
            bits,
            signed,
        })
    }
}

/// Choose the smallest shared representation with direct indexed reads.
/// Unlinked producers without data storage can try Packed::encode alone.
pub enum Encoding {
    Packed(Packed),
    Data { byte: bool },
}

impl Encoding {
    pub fn choose(values: &[i32], cancel: &CancellationToken) -> Result<Self, BackendCompileError> {
        if let Some(word) = Packed::encode(values) {
            return Ok(Self::Packed(word));
        }
        for &value in values {
            check_cancel(cancel)?;
            if u8::try_from(value).is_err() {
                return Ok(Self::Data { byte: false });
            }
        }
        Ok(Self::Data { byte: true })
    }
}
