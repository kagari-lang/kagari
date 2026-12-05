//! Names attached to executable exports.
use kagari_types::names::NameNamespace;

/// An authored export alias; the target retains its canonical definition path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExportName {
    pub namespace: NameNamespace,
    pub name: String,
}

impl ExportName {
    pub fn new(namespace: NameNamespace, name: impl Into<String>) -> Self {
        Self {
            namespace,
            name: name.into(),
        }
    }
}
