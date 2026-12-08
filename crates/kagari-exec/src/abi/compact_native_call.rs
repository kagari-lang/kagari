//! Status extension for Compact scalar entries only. The shared native call
//! layout, result slot and nonnegative helper statuses are unchanged.

/// Mark an overflow using bit 31 and put the logical word PC in the low 31 bits.
/// Returns `None` for a PC that does not fit. The result slot remains unwritten.
pub fn overflow_status(word_pc: usize) -> Option<i32> {
    i32::try_from(word_pc).ok().map(|pc| i32::MIN | pc)
}

/// Decode a candidate Compact overflow PC. The caller must check the PC against
/// the invoking body's admitted trap metadata before attributing overflow.
pub fn overflow_word_pc(status: i32) -> Option<usize> {
    (status < 0).then_some((status & i32::MAX) as usize)
}
