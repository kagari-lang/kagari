//! Analysis inputs, structured errors and completion evidence.
pub mod eligibility;
pub mod error;
#[cfg(test)]
pub(crate) mod external;
pub mod inputs;

#[cfg(test)]
mod tests;
