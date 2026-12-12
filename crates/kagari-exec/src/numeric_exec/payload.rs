//! Scalar payload semantics shared by checked adapters and prepared execution.

pub mod comparison;
mod integer;
pub mod operation;

#[derive(Debug, Clone, Copy)]
pub enum ScalarBinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
}

#[cfg(test)]
mod tests;
