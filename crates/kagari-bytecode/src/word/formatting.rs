//! The format operation selects a checked scalar mode or reads the exact
//! aggregate type of its source local. Display String uses a direct copy.

use super::numeric::{TYPES, type_tag};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

const DEBUG: u8 = 0x80;
const STRING: u8 = TYPES.len() as u8;
const STRUCTURAL: u8 = DEBUG | (STRING + 1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BuiltinFormat {
    Builtin { ty: BuiltinType, debug: bool },
    StructuralDebug,
}

impl BuiltinFormat {
    pub fn of(ty: &Ty, debug: bool) -> Option<Self> {
        match ty.kind() {
            TyKind::Builtin(ty) => Some(Self::Builtin { ty: *ty, debug }),
            TyKind::Struct(_)
            | TyKind::ValueStruct(_)
            | TyKind::Enum(_)
            | TyKind::Tuple(_)
            | TyKind::Array(_)
            | TyKind::NativeObject(_)
            | TyKind::Host(_)
                if debug =>
            {
                Some(Self::StructuralDebug)
            }
            _ => None,
        }
    }

    pub fn encode(self) -> Option<u32> {
        let Self::Builtin { ty, debug } = self else {
            return Some(u32::from(STRUCTURAL));
        };
        let tag = if ty == BuiltinType::String {
            debug.then_some(STRING)?
        } else {
            type_tag(ty)?
        };
        Some(u32::from(tag | if debug { DEBUG } else { 0 }))
    }

    pub fn decode(operand: u32) -> Option<Self> {
        let bits = u8::try_from(operand).ok()?;
        if bits == STRUCTURAL {
            return Some(Self::StructuralDebug);
        }
        let debug = bits & DEBUG != 0;
        let tag = bits & !DEBUG;
        let ty = if tag == STRING && debug {
            BuiltinType::String
        } else {
            *TYPES.get(usize::from(tag))?
        };
        Some(Self::Builtin { ty, debug })
    }

    pub fn protocol(self) -> Protocol {
        if matches!(self, Self::Builtin { debug: false, .. }) {
            Protocol::Display
        } else {
            Protocol::Debug
        }
    }

    pub fn scalar(self) -> bool {
        matches!(self, Self::Builtin { ty, .. } if ty != BuiltinType::String)
    }
}
