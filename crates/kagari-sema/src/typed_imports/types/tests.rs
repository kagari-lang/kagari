//! Contract tests for the owning module.

mod provenance;

use super::WorkspaceTypeSurfaces;
use crate::db::SemanticDb;

#[test]
fn prepared_surfaces_and_semantic_db_can_be_shared_by_reference() {
    fn assert_sync<T: Sync>() {}

    assert_sync::<WorkspaceTypeSurfaces<'static>>();
    assert_sync::<SemanticDb>();
}
