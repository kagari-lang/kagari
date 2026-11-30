//! Portable fingerprint of analysis limits.

use crate::{
    analysis::{AnalysisDatabase, error::AnalysisError},
    typeck::const_budget::ConstLimits,
};
use blake3::Hasher;
use kagari_common::cancellation::CancellationToken;
use kagari_syntax::parser::ParseLimits;

impl AnalysisDatabase {
    /// Fingerprints the analysis query limits.
    ///
    /// Caller sources and package selections (including an optional prelude) belong
    /// to the physical request, not this key. The replay root normalizes source names
    /// but does not affect analysis of already captured documents. This key is not
    /// executable loading evidence.
    ///
    /// Reuses the fingerprint until query limits change. Cancellation is
    /// checked even on a cache hit.
    pub fn environment_fingerprint(
        &self,
        cancel: &CancellationToken,
    ) -> Result<String, AnalysisError> {
        cancel.check()?;
        if let Some(fingerprint) = self.environment_fingerprint.get() {
            return Ok(fingerprint.clone());
        }
        let mut hash = Hasher::new_derive_key("kagari analysis environment v1");

        let ConstLimits {
            max_steps,
            max_depth,
        } = self.const_limits;
        let ParseLimits {
            max_diagnostics,
            max_nesting,
            max_tree_depth,
        } = self.parse_limits;
        for limit in [
            max_steps,
            max_depth,
            max_diagnostics,
            max_nesting,
            max_tree_depth,
            self.max_semantic_diagnostics,
        ] {
            hash.update(&(limit as u64).to_le_bytes());
        }
        cancel.check()?;
        let fingerprint = hash.finalize().to_hex().to_string();
        let _ = self.environment_fingerprint.set(fingerprint.clone());
        Ok(fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        analysis::{AnalysisDatabase, error::AnalysisError},
        typeck::const_budget::ConstLimits,
    };
    use kagari_common::cancellation::CancellationToken;
    use kagari_syntax::parser::ParseLimits;

    #[test]
    fn environment_identity_tracks_settings_and_observes_cancellation_on_cache_hits() {
        let token = CancellationToken::default();
        let mut db = AnalysisDatabase::default();
        let initial = db.environment_fingerprint(&token).unwrap();
        db.set_const_limits(ConstLimits {
            max_steps: 7,
            ..Default::default()
        });
        assert_ne!(initial, db.environment_fingerprint(&token).unwrap());
        db.set_const_limits(Default::default());
        assert_eq!(initial, db.environment_fingerprint(&token).unwrap());
        db.set_parse_limits(ParseLimits {
            max_nesting: 8,
            ..Default::default()
        });
        assert_ne!(initial, db.environment_fingerprint(&token).unwrap());
        db.set_parse_limits(Default::default());
        assert_eq!(initial, db.environment_fingerprint(&token).unwrap());
        db.set_max_semantic_diagnostics(13);
        assert_ne!(initial, db.environment_fingerprint(&token).unwrap());
        token.cancel();
        assert!(matches!(
            db.environment_fingerprint(&token),
            Err(AnalysisError::Cancelled)
        ));
    }
}
