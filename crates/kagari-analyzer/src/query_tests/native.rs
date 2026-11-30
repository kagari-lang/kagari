use crate::query_tests::native_fixture::module;
use kagari_hir::analysis::AnalysisDatabase;

pub(crate) fn database() -> AnalysisDatabase {
    let mut database = AnalysisDatabase::default();
    database.set_native_modules(vec![module()]);
    database
}
