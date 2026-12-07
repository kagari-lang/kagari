#![no_main]

use kagari_syntax_fuzz::compact;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    compact::check_input(data);
});
