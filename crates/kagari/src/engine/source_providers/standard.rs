//! Select the optional standard library and bind the implementations to checked source.
use super::InstalledBundle;
use crate::{CompileResult, error::EmbeddingError};
use kagari_base::identity::PackageId;
use kagari_std_source::LIBRARY;
use std::collections::BTreeSet;

impl InstalledBundle {
    pub(super) fn with_standard_defaults(owners: BTreeSet<PackageId>) -> CompileResult<Self> {
        Ok(Self {
            owners,
            aliases: LIBRARY.aliases(),
            prelude: LIBRARY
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
