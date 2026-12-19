//! Exercise the compact file decoder and independent admission, without execution.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::CompactProgram, verify::VerifiedCompactProgram, wire};

/// Campaign cap for both raw input and structured input including its recipe.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// Decode bytes verbatim and verify any decoded product. On decode failure,
/// also try an eight-byte word mutation recipe followed by a compact file.
/// Decode and admission errors are expected; panics are not caught.
pub fn check_input(data: &[u8]) {
    let cancel = CancellationToken::default();
    let _ = admit(data, &cancel, |_, _, _| {}, |_| {});
}

/// Decode and verify independently of any executable installation.
pub fn admit(
    data: &[u8],
    cancel: &CancellationToken,
    mut observe: impl FnMut(&str, &str, Option<&str>),
    capture: impl FnOnce(&CompactProgram),
) -> Option<VerifiedCompactProgram> {
    if data.len() > MAX_INPUT_BYTES {
        observe("decode", "oversized", None);
        return None;
    }
    let program = match wire::decode(data, cancel) {
        Ok(program) => {
            observe("decode", "raw", None);
            program
        }
        Err(error) => match corrupt_one_word(data, cancel) {
            Some(program) => {
                observe("decode", "word-edit", None);
                program
            }
            None => {
                observe("decode", "rejected", Some(&error.to_string()));
                return None;
            }
        },
    };
    capture(&program);
    match VerifiedCompactProgram::new(program, cancel) {
        Ok(product) => {
            observe("verify", "admitted", None);
            Some(product)
        }
        Err(error) => {
            observe("verify", "rejected", Some(&error.to_string()));
            None
        }
    }
}

fn corrupt_one_word(data: &[u8], cancel: &CancellationToken) -> Option<CompactProgram> {
    let (&[f0, f1, w0, w1, m0, m1, m2, m3], seed) = data.split_first_chunk()?;
    let mut program = wire::decode(seed, cancel).ok()?;
    let function =
        usize::from(u16::from_le_bytes([f0, f1])).checked_rem(program.functions.len())?;
    let words = &mut program.functions[function].words;
    let word = usize::from(u16::from_le_bytes([w0, w1])).checked_rem(words.len())?;
    // Leave all word counts, origins and evidence intact; only admission interprets the edit.
    words[word].0 ^= u32::from_le_bytes([m0, m1, m2, m3]);
    Some(program)
}
