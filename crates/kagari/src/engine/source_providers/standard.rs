//! Select the optional standard library and bind the implementations to checked source.
use super::InstalledBundle;
use crate::{CompileResult, error::EmbeddingError};
use kagari_base::identity::PackageId;
use kagari_stdlib::{documents, selection::Selection};
use std::collections::BTreeSet;

impl InstalledBundle {
    pub(super) fn with_standard_defaults(
        owners: BTreeSet<PackageId>,
        selection: Selection,
    ) -> CompileResult<Self> {
        Ok(Self {
            owners,
            selection,
            generated: Default::default(),
            explicit: Default::default(),
            scoped: Default::default(),
            contracts: Default::default(),
            platform: None,
            aliases: documents::library().aliases(),
            prelude: documents::library()
                .offered_preludes()
                .next()
                .transpose()
                .map_err(source_error)?,
        })
    }
}

fn source_error(error: impl ToString) -> EmbeddingError {
    EmbeddingError::Source {
        message: error.to_string(),
    }
}
