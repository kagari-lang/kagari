//! Independent admission for compact executable products.

mod flow;
mod liveness;
mod origins;
mod product;
mod structure;

#[cfg(test)]
mod tests;

use self::{product::Product, structure::verify_function};
use crate::compact::{
    catalog, evidence,
    program::{CompactFunction, CompactProgram},
    word::DecodedInstruction,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{decode_limits::MAX_INSTRUCTIONS, ids::FunctionRef};
use thiserror::Error;

/// References to retain when parking at one `Await` in a verified function.
#[derive(Debug, PartialEq, Eq)]
pub struct ParkLiveness {
    /// Function-relative word PC of the instruction start (including a `Wide` prefix).
    pub pc: u32,
    refs: Box<[u64]>,
}

impl ParkLiveness {
    /// Bit `slot % 64` of word `slot / 64` identifies a live reference local.
    /// The snapshot is taken before the result is written. Pending awaitables
    /// are rooted separately; the operand slot is kept only if otherwise live.
    pub fn ref_mask(&self) -> &[u64] {
        &self.refs
    }
}

/// A compact product failed admission. No partial verification seal is returned.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    #[error("invalid compact product: {0}")]
    InvalidProduct(&'static str),
    #[error("compact verification limit exceeded: {0}")]
    Limit(&'static str),
    #[error("compact verification cancelled")]
    Cancelled,
}

/// An immutable compact product with independently verified tables and code.
#[derive(Debug)]
pub struct VerifiedCompactProgram {
    program: CompactProgram,
    decoded: Vec<Vec<DecodedInstruction>>,
    park_liveness: Vec<Option<Box<[ParkLiveness]>>>,
}

impl VerifiedCompactProgram {
    /// Verify the complete product, its supported instructions, and its reload
    /// evidence. Returns an error for invalid or unsupported products, exhausted
    /// verification limits, or cancellation.
    pub fn new(program: CompactProgram, cancel: &CancellationToken) -> Result<Self, VerifyError> {
        catalog::verify_product(&program, cancel)?;
        let mut budget = Budget::new(cancel);
        let mut product = Product::new(&program, &budget)?;
        let mut decoded = Vec::with_capacity(program.functions.len());
        let mut park_liveness = Vec::with_capacity(program.functions.len());
        for function in &program.functions {
            budget.check()?;
            let verified = verify_function(&mut product, function, &mut budget)?;
            decoded.push(verified.decoded);
            park_liveness.push(verified.park_liveness);
        }
        evidence::verify_evidence(&program, &decoded, cancel)?;
        budget.check()?;
        Ok(Self {
            program,
            decoded,
            park_liveness,
        })
    }

    /// The exact, unmodifiable product that was admitted.
    pub fn program(&self) -> &CompactProgram {
        &self.program
    }

    /// Read a body by its program-wide function ID.
    pub fn function(&self, function: FunctionRef) -> Option<&CompactFunction> {
        self.program.functions.get(function.index())
    }

    /// Instructions in word-PC order, excluding prefix and extension words.
    pub fn instructions(&self, function: FunctionRef) -> Option<&[DecodedInstruction]> {
        self.decoded.get(function.index()).map(Vec::as_slice)
    }

    /// Derived masks in increasing word-PC order, one per `Await`.
    /// Unreachable sites have empty live sets. Returns `None` for synchronous
    /// bodies and unknown function IDs.
    pub fn park_liveness(&self, function: FunctionRef) -> Option<&[ParkLiveness]> {
        self.park_liveness.get(function.index())?.as_deref()
    }
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    words: usize,
    work: usize,
    operands: usize,
    park_bytes: usize,
}

impl<'a> Budget<'a> {
    fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            words: MAX_INSTRUCTIONS,
            work: 32 * MAX_INSTRUCTIONS,
            operands: 2 * MAX_INSTRUCTIONS,
            park_bytes: 64 * 1024 * 1024,
        }
    }

    fn check(&self) -> Result<(), VerifyError> {
        self.cancel.check().map_err(|_| VerifyError::Cancelled)
    }

    fn words(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(&mut self.words, count, "total function words")
    }

    fn work(&mut self, count: usize) -> Result<(), VerifyError> {
        self.check()?;
        charge(&mut self.work, count, "instruction verification work")
    }

    fn operands(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(
            &mut self.operands,
            count,
            "expanded call arguments and switch edges",
        )
    }

    fn park_bytes(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(&mut self.park_bytes, count, "total park liveness memory")
    }
}

fn charge(remaining: &mut usize, count: usize, limit: &'static str) -> Result<(), VerifyError> {
    *remaining = remaining
        .checked_sub(count)
        .ok_or(VerifyError::Limit(limit))?;
    Ok(())
}

fn require(valid: bool, reason: &'static str) -> Result<(), VerifyError> {
    if valid {
        Ok(())
    } else {
        Err(VerifyError::InvalidProduct(reason))
    }
}
