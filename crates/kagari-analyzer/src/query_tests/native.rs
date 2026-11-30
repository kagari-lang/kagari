use crate::query_tests::{fixture_module, set_fixture};
use kagari_common::identity::ModuleIdentity;
use kagari_source::{identity::FileId, source_database::SourceDatabase};

pub(super) fn bindings_module() -> ModuleIdentity {
    fixture_module("demo", &["bindings"])
}

pub(super) fn insert_bindings(sources: &mut SourceDatabase) -> FileId {
    set_fixture(
        sources,
        "exports/demo/bindings.kgr",
        bindings_module(),
        include_str!("../../tests/fixtures/native-bindings.kgr"),
    )
}
