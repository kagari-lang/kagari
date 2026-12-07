//! Exercise the compact file decoder and independent admission, without execution.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{program::CompactProgram, verify::VerifiedCompactProgram, wire};

/// Campaign cap for both raw input and structured input including its recipe.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// Decode bytes verbatim and verify any decoded product. On decode failure,
/// also try an eight-byte word mutation recipe followed by a compact file.
/// Decode and admission errors are expected; panics are not caught.
pub fn check_input(data: &[u8]) {
    if data.len() > MAX_INPUT_BYTES {
        return;
    }
    let cancel = CancellationToken::default();
    let program = wire::decode(data, &cancel)
        .ok()
        .or_else(|| corrupt_one_word(data, &cancel));
    if let Some(program) = program {
        let _ = VerifiedCompactProgram::new(program, &cancel);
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
