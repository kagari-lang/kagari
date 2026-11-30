//! Immutable core documents and settings for an independent analysis session.
use crate::{analysis::AnalysisDatabase, typeck::const_budget::ConstLimits};

use kagari_source::{source::SourceFile, source_database::SourceDatabaseError};
use kagari_syntax::parser::ParseLimits;

use std::sync::Arc;

/// Immutable core documents, source root and query limits.
/// Restoring starts with a fresh identity context. Authored request documents and
/// their package bindings are supplied separately in a `SourceSnapshot`.
#[derive(Debug, Clone)]
pub struct AnalysisInputs {
    source_root: String,

    core: Arc<[Arc<SourceFile>]>,
    const_limits: ConstLimits,
    parse_limits: ParseLimits,
    max_semantic_diagnostics: usize,
}

impl AnalysisDatabase {
    /// Exercise an altered bundled resource without exposing an alternate core policy.
    #[cfg(test)]
    pub(crate) fn replace_core_fixture(&mut self, fixture: Arc<SourceFile>) {
        let bundled = Arc::make_mut(&mut self.core);
        let owner = bundled
            .iter_mut()
            .find(|m| m.module_identity() == fixture.module_identity())
            .expect("fixture must replace an existing core owner");
        *owner = fixture;
        self.environment_fingerprint.take();
    }

    /// Captures only immutable inputs, independently of any returned results.
    pub fn inputs(&self) -> Arc<AnalysisInputs> {
        Arc::new(AnalysisInputs {
            source_root: self.source_root.clone(),

            core: self.core.clone(),
            const_limits: self.const_limits,
            parse_limits: self.parse_limits,
            max_semantic_diagnostics: self.max_semantic_diagnostics,
        })
    }
}

impl AnalysisInputs {
    /// Creates a fresh analysis session with the captured core and settings, without I/O.
    pub fn database(&self) -> Result<AnalysisDatabase, SourceDatabaseError> {
        let mut database = AnalysisDatabase::new(&self.source_root)?;

        database.core = self.core.clone();
        database.const_limits = self.const_limits;
        database.parse_limits = self.parse_limits;
        database.max_semantic_diagnostics = self.max_semantic_diagnostics;
        Ok(database)
    }

    pub fn source_root(&self) -> &str {
        &self.source_root
    }

    /// Bundled authored documents, separate from the physical request snapshot.
    pub fn core_modules(&self) -> &[Arc<SourceFile>] {
        &self.core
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
    use crate::{tests::authored_sources, typeck::table::CallTarget};
    use kagari_common::identity::DefinitionKind;
    use kagari_source::source_database::SourceDatabase;

    #[test]
    fn snapshot_replays_authored_documents_and_package_selection_in_a_fresh_session() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<AnalysisInputs>();
        let cancel = Default::default();
        let mut database = AnalysisDatabase::new("/capsule").unwrap();
        let const_limits = ConstLimits {
            max_steps: 1234,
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
            .find(|file| file.module_identity().package.0 == "app")
            .unwrap()
            .id();
        let check_target = |snapshot: &crate::analysis::AnalysisSnapshot, selected: &str| {
            snapshot.check_program(root, &cancel).unwrap();
            let file = snapshot.file(root).unwrap();
            let facts = file.result().facts();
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
            let owner = file.definitions().resolve(id).unwrap();
            assert_eq!(owner.module().package.0, selected);
            let item = owner.last().unwrap();
            assert_eq!((item.kind, item.name), (DefinitionKind::Function, "number"));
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
        assert_ne!(check_target(&rebuilt, "left"), old_target);
        assert!(Arc::ptr_eq(
            snapshot.physical_sources().file(root).unwrap(),
            rebuilt.physical_sources().file(root).unwrap()
        ));
    }
}
