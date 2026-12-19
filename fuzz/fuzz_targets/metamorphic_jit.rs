#![no_main]

use kagari_syntax_fuzz::{metamorphic, record_reached};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if metamorphic::check_input(data, |_| {}).is_some() {
        record_reached("metamorphic_jit");
    }
});
