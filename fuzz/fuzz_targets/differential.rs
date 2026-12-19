#![no_main]

use kagari_syntax_fuzz::{differential, record_reached};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if differential::check_input(data, |_| {}).is_some_and(|coverage| coverage.native == 2) {
        record_reached("differential");
    }
});
