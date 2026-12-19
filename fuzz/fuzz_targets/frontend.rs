#![no_main]

use kagari_syntax_fuzz::{
    frontend::{Outcome, check_input},
    record_reached,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if check_input(data) == Outcome::Compact {
        record_reached("frontend");
    }
});
