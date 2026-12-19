use super::at;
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

fn expected(text: &str, anchor: &str) -> Option<Ty> {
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
    let selected = SelectedBody::at(module, offset, &cancel).unwrap();
    let query = selected.as_ref().map(|body| body.queries(&cancel));
    at(module, &site, query.as_ref(), &cancel).unwrap()
}
