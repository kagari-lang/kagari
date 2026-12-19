#![no_main]

use kagari_syntax_fuzz::{
    formatter::{Outcome, check_input},
    record_reached,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if matches!(check_input(data), Outcome::Formatted | Outcome::RangeEdit) && !data.is_empty() {
        record_reached("formatter");
    }
});
