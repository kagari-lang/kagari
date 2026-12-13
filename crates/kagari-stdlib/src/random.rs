//! Closed range validation for the script-owned `std::random::Rng` stream.

use kagari_runtime::{compact::NativeFault, native::bundled::NativeModule};

pub(crate) fn register(m: &mut NativeModule) {
    m.function("range_span", range_span);
}

fn range_span(min: i64, max: i64) -> Result<u64, NativeFault> {
    if min >= max {
        return Err(NativeFault::Failed("Rng range requires min < max"));
    }
    Ok(max.abs_diff(min))
}
