use super::{Destination, at};
use crate::{
    file::SelectedBody, ide::completion::context::CompletionSite, query_tests::with_foundation,
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

const EXPECTED: &str = include_str!("../../../../tests/fixtures/lsp/completion-expected.kgr");

#[test]
fn expected_types_use_declared_destinations_and_the_active_call_parameter() {
    assert_eq!(
        expected(EXPECTED, "measure(tally, ena"),
        Some(Ty::builtin(BuiltinType::Bool))
    );
    assert_eq!(
        expected(EXPECTED, "return tal"),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        expected(EXPECTED, "fn enabled() -> bool {\n    tr"),
        Some(Ty::builtin(BuiltinType::Bool))
    );
    assert!(matches!(
        expected(EXPECTED, "val callback: fn() -> i32 = ch").as_ref().map(Ty::kind),
        Some(TyKind::Function { params, result })
            if params.is_empty() && result.as_ref() == &Ty::builtin(BuiltinType::I32)
    ));
    assert_eq!(expected(EXPECTED, "val inferred = tal"), None);
}

#[test]
fn expected_types_outlive_missing_initializer_and_argument_tokens() {
    let text = EXPECTED
        .replace("const LIMIT: i32 = 3;", "const LIMIT: i32 = ;")
        .replace("val enabled: bool = true;", "val enabled: bool = ;")
        .replace("measure(tally, enabled);", "measure(tally, );");
    assert_eq!(
        expected(&text, "const LIMIT: i32 = "),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        expected(&text, "val enabled: bool = "),
        Some(Ty::builtin(BuiltinType::Bool))
    );
    assert_eq!(
        expected(&text, "measure(tally, "),
        Some(Ty::builtin(BuiltinType::Bool))
    );
}

#[test]
fn completion_destinations_stop_at_unrelated_syntax_and_keep_missing_values() {
    let boolean = Ty::builtin(BuiltinType::Bool);
    let integer = Ty::builtin(BuiltinType::I32);
    for (marked, wanted) in [
        ("fn f() -> i32 { ¦ }", Some(&integer)),
        ("fn f() -> i32 { val x = 1; ¦", Some(&integer)),
        ("fn f() -> i32 { ¦ 1 }", None),
        ("fn f() -> i32 { if true {} ¦ }", Some(&integer)),
        ("fn f() -> i32 { val g = || { ¦ }; 1 }", None),
        ("fn f() { var x: i32 = 0; x = ¦; }", Some(&integer)),
        ("fn f() { var x: i32 = 0; x¦ = 1; }", None),
        ("fn f() { if ¦ {} }", Some(&boolean)),
        ("fn f() { while t¦ {} }", Some(&boolean)),
        ("fn f() { if true && ¦ {} }", Some(&boolean)),
        ("fn f() { if true | t¦ {} }", None),
        ("fn f() { if val x = t¦ {} }", None),
        ("fn f() { match 1 { x if t¦ => 1 } }", Some(&boolean)),
        ("fn f() { match 1 { x if true => ¦ } }", None),
        (
            "fn a(x: i32) {} fn b(v: bool) -> i32 { 1 } fn f() { a(b(¦)) }",
            Some(&boolean),
        ),
        ("fn a(x: i32) {} fn f() { a(unknown(¦)) }", None),
        (
            "fn a(x: i32, b: bool) {} fn f() { a(n¦!true) }",
            Some(&integer),
        ),
        ("fn f() -> ((i32,i32),bool) { ((1,2), ¦) }", Some(&boolean)),
        (
            "fn f() -> fn() -> [(bool,i32)] { || [(true, n¦)] }",
            Some(&integer),
        ),
        ("fn f() -> [bool] { [¦] }", Some(&boolean)),
        ("fn f() -> [bool] { [true; n¦] }", None),
        ("fn f() -> fn() -> bool { || ¦ }", Some(&boolean)),
        (
            "fn f() -> bool { val x = async { return n¦; }; true }",
            None,
        ),
        (
            "fn f() -> fn() -> bool { || { if true { return n¦; } false } }",
            Some(&boolean),
        ),
        ("fn f() -> bool { (n¦, 1) }", None),
        (
            "fn f() -> (bool, bool, i32, bool) { (true, false 1, t¦) }",
            Some(&boolean),
        ),
        ("fn f() -> bool { (ma¦).flag }", None),
        ("fn f() -> [bool] { [¦.flag] }", None),
        ("fn f() -> [bool] { [s.fl¦] }", Some(&boolean)),
        ("fn f() -> [bool] { [(¦)] }", Some(&boolean)),
        (
            "fn f() -> fn() -> core::future::Future<bool> { async || t¦ }",
            Some(&boolean),
        ),
        (
            "fn f() -> core::future::Future<i32> { async { return n¦; } }",
            Some(&integer),
        ),
        ("fn f() -> core::task::Task<bool> { async { t¦ } }", None),
    ] {
        let (before, after) = marked.split_once('¦').unwrap();
        assert_eq!(
            expected(&format!("{before}{after}"), before).as_ref(),
            wanted,
            "{marked}"
        );
    }
}

#[test]
fn field_values_use_the_applied_type_and_selected_field_name() {
    let target = destination(
        "fn take(pair:(i32,bool)) {} fn f() { take((1, t)); }",
        "take((1, t",
    )
    .unwrap();
    assert_eq!(target.ty, Ty::builtin(BuiltinType::Bool));
    assert_eq!(target.name, None);
    for (text, anchor) in [
        (
            "struct S<T> { val x: T } fn f() { val s = S<bool> { x:  }; }",
            "x:  ",
        ),
        (
            "struct S<T> { var x: T } fn f(s: S<bool>) { s.x = true; }",
            "s.x = t",
        ),
    ] {
        let target = destination(text, anchor).unwrap();
        assert_eq!(target.ty, Ty::builtin(BuiltinType::Bool));
        assert_eq!(target.name.as_deref(), Some("x"));
    }
}

fn expected(text: &str, anchor: &str) -> Option<Ty> {
    destination(text, anchor).map(|destination| destination.ty)
}

fn destination(text: &str, anchor: &str) -> Option<Destination> {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "completion-expected.kgr",
            text.to_owned(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &cancel)
        .unwrap();
    let module = view.module(file).unwrap();
    let offset = text.find(anchor).expect("expected-type cursor anchor") + anchor.len();
    let syntax = module.syntax();
    let site = CompletionSite::at(&syntax, offset, &cancel)
        .unwrap()
        .unwrap();
    let selected = SelectedBody::at(module, site.lexical_position().0, &cancel).unwrap();
    let query = selected.as_ref().map(|body| body.queries(&cancel));
    at(module, &site, query.as_ref(), &cancel).unwrap()
}
