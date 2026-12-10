use crate::file::FileQueries;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::*;
use kagari_types::{
    scalar::*,
    ty::{Ty, TyKind},
};

use kagari_source::diagnostic::DiagnosticKind;

#[test]
fn branch_and_array_merges_recover_complementary_member_facts() {
    for (expression, array, conflict) in [
        (
            "if true { (missing, true) } else { (1, missing) }",
            false,
            false,
        ),
        (
            "match 0 { 0 => (missing, true), _ => (1, missing) }",
            false,
            false,
        ),
        ("[(missing, true), (1, missing)]", true, false),
        ("[(missing, true), (1, missing), (false, true)]", true, true),
    ] {
        let text = format!("fn bad() {{ val combined = {expression}; combined; }}");
        let mut sources = SourceDatabase::default();
        let root = sources
            .set("merge.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let mut db = SemanticDb::default();
        let snapshot = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let file = snapshot.module(root).unwrap();
        let pair = Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool),
        ]);
        let expected = if array {
            Ty::array(Box::new(pair))
        } else {
            pair
        };
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind("combined").unwrap()),
            Some(expected),
            "{expression}"
        );
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| matches!(
                    d.kind,
                    DiagnosticKind::ArrayElementTypeMismatch { .. }
                        | DiagnosticKind::IfBranchTypeMismatch { .. }
                        | DiagnosticKind::MatchArmTypeMismatch { .. }
                )),
            conflict,
            "{expression}"
        );
        assert!(snapshot.check_program(root, &Default::default()).is_err());
    }
}

#[test]
fn generic_type_parameters_navigate_and_rebase_without_losing_their_owner() {
    let text = "fn before() {} struct Cell<T> { val value: T } enum Packet<T> { Data(T) } fn read(x: Cell<i32>) -> i32 { x.value }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("generic.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let old_file = old.module(id).unwrap();
    assert!(
        old_file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        old_file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let parameter = FileQueries::new(old_file, &Default::default())
        .unwrap()
        .definition_at(text.find("value: T").unwrap() + 7)
        .unwrap();
    assert_eq!(
        parameter.source_location().unwrap().range.start,
        text.find("Cell<T").unwrap() + 5
    );
    let payload = FileQueries::new(old_file, &Default::default())
        .unwrap()
        .definition_at(text.find("Data(T").unwrap() + 5)
        .unwrap();
    assert_ne!(payload.id, parameter.id);
    let edit = text.replace("fn before() {}", "fn before() { val n = 1; }");
    sources
        .set("generic.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let changed = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = changed.module(id).unwrap();
    let new_parameter = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(edit.find("value: T").unwrap() + 7)
        .unwrap();
    assert_eq!(new_parameter.id, parameter.id);
    assert_eq!(
        new_parameter.source_location().unwrap().range.start,
        edit.find("Cell<T").unwrap() + 5
    );
    assert!(matches!(
        (FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(edit.rfind("value").unwrap()))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Builtin(BuiltinType::I32))
    ));
}
