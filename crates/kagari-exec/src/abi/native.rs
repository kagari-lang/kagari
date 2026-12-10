use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BackendId(String);

impl BackendId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BackendId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BackendTarget {
    pub triple: String,
    pub pointer_width: u8,
    pub features: Vec<String>,
}

impl BackendTarget {
    pub fn new(triple: impl Into<String>, pointer_width: u8) -> Self {
        Self {
            triple: triple.into(),
            pointer_width,
            features: Vec::new(),
        }
    }
}

/// Keeps executable pages alive for every installed immutable execution version.
/// Backend implementations release their pages only when the final owner is dropped,
/// possibly on a different thread from compilation. Published code is immutable;
/// sharing an owner grants no permission to enter a runtime concurrently.
pub trait NativeCodeOwner: fmt::Debug + Send + Sync {}
