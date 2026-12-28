pub mod admission;
pub(crate) mod elaborate;

#[cfg(test)]
pub(crate) mod work_metrics;

pub mod lower;
pub mod program;
pub mod provenance;
pub mod reuse;
pub mod source_package;
pub(crate) mod types;
pub mod unit;

/// Compiler identity included in source preparation and cache fingerprints.
pub const COMPILER_FINGERPRINT: &str = concat!(
    "kagari-compiler/",
    env!("CARGO_PKG_VERSION"),
    "/postcard1/constructor-patterns"
);
