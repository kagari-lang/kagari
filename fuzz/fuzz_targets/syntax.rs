#![no_main]

use kagari_syntax_fuzz::{check_input, record_reached};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if check_input(data) {
        record_reached("syntax");
    }
});
