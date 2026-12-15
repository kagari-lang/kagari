//! Textual inspection of a verified program in module and function slot order.

use super::VerifiedMirProgram;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::fmt::{self, Write};

impl VerifiedMirProgram {
    /// Render the verified bodies in block ID order, marking each entry block.
    /// Cancellation discards the entire listing, including any completed modules.
    pub fn render(&self, cancel: &CancellationToken) -> Result<String, Cancelled> {
        let mut output = Listing {
            cancel,
            text: String::new(),
        };
        self.write_listing(&mut output).map_err(|_| Cancelled)?;
        cancel.check()?;
        Ok(output.text)
    }

    fn write_listing(&self, output: &mut Listing<'_>) -> fmt::Result {
        writeln!(output, "verified MIR overflow={:?}", self.overflow())?;
        writeln!(output, "root {:?}", self.root())?;
        for module in self.modules() {
            writeln!(output, "\nmodule {:?}", module.identity)?;
            for function in &module.functions {
                writeln!(output, "\ninstance {:?}", function.instance)?;
                write!(output, "{function}")?;
            }
        }
        Ok(())
    }
}

/// Poll inside the existing function formatter, including long operand lists.
/// Appending to a String is infallible, so only cancellation yields a format error.
struct Listing<'a> {
    cancel: &'a CancellationToken,
    text: String,
}

impl Write for Listing<'_> {
    fn write_str(&mut self, part: &str) -> fmt::Result {
        self.cancel.check().map_err(|_| fmt::Error)?;
        self.text.push_str(part);
        Ok(())
    }
}
