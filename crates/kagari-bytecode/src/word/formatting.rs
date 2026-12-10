//! Exact builtin type and mode for a checked formatting operand.

use super::numeric::{TYPES, type_tag};
use kagari_types::{language::Protocol, scalar::BuiltinType};

const DEBUG: u8 = 0x80;
const STRING: u8 = TYPES.len() as u8;

/// `FormatBuiltin` carries an inhabited builtin scalar or the Debug String case.
/// Display String uses the independently bounded direct copy instruction.
#[derive(Clone, Copy)]
pub struct BuiltinFormat {
    pub ty: BuiltinType,
    pub debug: bool,
}

impl BuiltinFormat {
    pub fn encode(self) -> Option<u32> {
        let tag = if self.ty == BuiltinType::String {
            self.debug.then_some(STRING)?
        } else {
            type_tag(self.ty)?
        };
        Some(u32::from(tag | if self.debug { DEBUG } else { 0 }))
    }

    pub fn decode(operand: u32) -> Option<Self> {
        let bits = u8::try_from(operand).ok()?;
        let debug = bits & DEBUG != 0;
        let tag = bits & !DEBUG;
        let ty = if tag == STRING && debug {
            BuiltinType::String
        } else {
            *TYPES.get(usize::from(tag))?
        };
        Some(Self { ty, debug })
    }

    pub fn protocol(self) -> Protocol {
        if self.debug {
            Protocol::Debug
        } else {
            Protocol::Display
        }
    }
}
