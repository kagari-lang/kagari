//! Immutable settings for an independent analysis session.
use crate::{db::SemanticDb, typeck::const_budget::ConstLimits};

use kagari_source::source_database::SourceDatabaseError;
use kagari_syntax::parser::ParseLimits;

/// Immutable source root and query limits.
/// Restoring starts with a fresh identity context. Authored request documents and
/// their package bindings are supplied separately in a `SourceSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisInputs {
    source_root: String,
    const_limits: ConstLimits,
    parse_limits: ParseLimits,
    max_semantic_diagnostics: usize,
}

impl AnalysisInputs {
    pub(crate) fn new(
        source_root: String,
        const_limits: ConstLimits,
        parse_limits: ParseLimits,
        max_semantic_diagnostics: usize,
    ) -> Self {
        Self {
            source_root,
            const_limits,
            parse_limits,
            max_semantic_diagnostics,
        }
    }

    /// Creates a fresh analysis session with the captured settings, without I/O.
    pub fn database(&self) -> Result<SemanticDb, SourceDatabaseError> {
        let mut database = SemanticDb::new(&self.source_root)?;

        database.set_const_limits(self.const_limits);
        database.set_parse_limits(self.parse_limits);
        database.set_max_semantic_diagnostics(self.max_semantic_diagnostics);
        Ok(database)
    }

    pub fn source_root(&self) -> &str {
        &self.source_root
    }

    pub fn const_limits(&self) -> ConstLimits {
        self.const_limits
    }

    pub fn parse_limits(&self) -> ParseLimits {
        self.parse_limits
    }

    pub fn max_semantic_diagnostics(&self) -> usize {
        self.max_semantic_diagnostics
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::ProjectView, tests::authored_sources, typeck::table::CallTarget};
    use kagari_base::identity::DefinitionKind;
    use kagari_source::source_database::SourceDatabase;
    use std::sync::Arc;

    #[test]
    fn snapshot_replays_authored_documents_and_package_selection_in_a_fresh_session() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<AnalysisInputs>();
        send_sync::<ProjectView>();
        let cancel = Default::default();
        let mut database = SemanticDb::new("/capsule").unwrap();
        let const_limits = ConstLimits {
            max_steps: Some(1234),
            max_depth: 31,
        };
        let parse_limits = ParseLimits {
            max_nesting: 50,
            ..Default::default()
        };
        database.set_const_limits(const_limits);
        database.set_parse_limits(parse_limits);
        database.set_max_semantic_diagnostics(23);
        let mut docs = SourceDatabase::default();
        let app = include_str!("../../tests/fixtures/analysis/input_app.kgr");
        let provider = include_str!("../../tests/fixtures/analysis/input_provider.kgr");
        let files = [
            ("app", "main", app),
            ("left", "", provider),
            ("right", "", provider),
        ];
        let sources = authored_sources(&mut docs, files, &[("app", "host", "left")]);
        let root = sources
            .files()
            .find(|file| file.module_identity().package().as_str() == "app")
            .unwrap()
            .id();
        let check_target = |snapshot: &ProjectView, selected: &str| {
            snapshot.check_program(root, &cancel).unwrap();
            let file = snapshot.module(root).unwrap();
            let facts = file.analyze(&Default::default()).unwrap().facts();
            let target = facts
                .lowered
                .module
                .nodes
                .expressions()
                .find_map(|(id, _)| facts.typed.type_table().call_resolution(id))
                .unwrap();
            let CallTarget::SourceFunction(id) = target.target else {
                panic!("expected a source Native declaration")
            };
            let owner = &id;
            assert_eq!(owner.module().package().as_str(), selected);
            assert_eq!(
                (owner.kind(), owner.name()),
                (Some(DefinitionKind::Function), Some("number"))
            );
            id
        };
        let snapshot = database.snapshot(sources, &cancel).unwrap();
        let old_target = check_target(&snapshot, "left");
        let inputs = snapshot.inputs().clone();
        let fingerprint = database.environment_fingerprint(&cancel).unwrap();
        let other = authored_sources(&mut docs, files, &[("app", "host", "right")]);
        let current = database.snapshot(other, &cancel).unwrap();
        assert_eq!(
            database.environment_fingerprint(&cancel).unwrap(),
            fingerprint
        );
        assert_ne!(check_target(&current, "right"), old_target);
        assert_eq!(check_target(&snapshot, "left"), old_target);
        database.set_const_limits(Default::default());
        database.set_parse_limits(Default::default());
        database.set_max_semantic_diagnostics(1);
        drop(database);
        assert_eq!(inputs.const_limits(), const_limits);
        assert_eq!(inputs.parse_limits(), parse_limits);
        assert_eq!(inputs.max_semantic_diagnostics(), 23);
        assert_eq!(inputs.source_root(), "/capsule");
        let mut fresh = inputs.database().unwrap();
        assert_eq!(fresh.environment_fingerprint(&cancel).unwrap(), fingerprint);
        let rebuilt = fresh
            .snapshot(snapshot.physical_sources().clone(), &cancel)
            .unwrap();
        assert_eq!(check_target(&rebuilt, "left"), old_target);
        let arena = |snapshot: &ProjectView| {
            let file = snapshot.module(root).unwrap();
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena()
        };
        assert_ne!(arena(&rebuilt), arena(&snapshot));
        assert!(Arc::ptr_eq(
            snapshot.physical_sources().file(root).unwrap(),
            rebuilt.physical_sources().file(root).unwrap()
        ));
    }
}
