//! Pure substitutions shared by Compact verification and its backends.
//! Arguments name the callee prefix. No expression is wire evidence.

/// Right input relative to the original scalar parameter prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Param(u16),
    Immediate(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arithmetic {
    AddI32,
    SubI32,
}

/// A single expression after eliminating internal copies and forwarding calls.
/// A field always names the declaring body's verified and relocated operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarExpr {
    Param(u16),
    Immediate(i32),
    Binary {
        op: Arithmetic,
        lhs: u16,
        rhs: Input,
    },
    Field {
        ordinal: u16,
    },
}

impl ScalarExpr {
    pub fn parameter(self) -> Option<u16> {
        if let Self::Param(index) = self {
            Some(index)
        } else {
            None
        }
    }

    pub fn input(self) -> Option<Input> {
        match self {
            Self::Param(i) => Some(Input::Param(i)),
            Self::Immediate(n) => Some(Input::Immediate(n)),
            _ => None,
        }
    }

    pub fn substitute(self, args: &[Option<Self>]) -> Option<Self> {
        let get = |i: u16| args.get(usize::from(i)).copied().flatten();
        match self {
            Self::Param(i) => get(i),
            Self::Immediate(_) => Some(self),
            Self::Binary { op, lhs, rhs } => Some(Self::Binary {
                op,
                lhs: get(lhs)?.parameter()?,
                rhs: match rhs {
                    Input::Param(i) => get(i)?.input()?,
                    Input::Immediate(_) => rhs,
                },
            }),
            Self::Field { .. } => None,
        }
    }

    pub fn fallible(self) -> bool {
        matches!(self, Self::Binary { .. } | Self::Field { .. })
    }
}
