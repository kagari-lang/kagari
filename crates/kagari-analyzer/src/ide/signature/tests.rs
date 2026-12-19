use super::{SignatureInfo, signature_help_at};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/signature-calls.kgr");

fn find_signature(source: &str, cursor: usize) -> Option<SignatureInfo> {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("signature.kgr", source.into(), SourceLayer::Base)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = signature_help_at(&view, file, cursor, &CancellationToken::default()).unwrap();
    assert!(view.module(file).unwrap().checked_analysis().is_none());
    result
}

#[test]
fn open_generic_call_uses_the_declared_contract_without_inferred_arguments() {
    let cursor = SOURCE.find("generic(1)").unwrap() + "generic(".len();
    let signature = find_signature(&SOURCE[..cursor], cursor).unwrap();
    assert_eq!(signature.active_parameter, 0);
    assert_eq!(signature.label, "fn generic(value: T) -> T");
    let parameter = signature.parameters[0].label;
    assert_eq!(&signature.label[parameter.start..parameter.end], "value: T");
}

#[test]
fn nested_commas_and_trailing_trivia_select_the_outer_argument_slot() {
    let call = SOURCE.find("outer(inner(a, b), true)").unwrap();
    let outer_slot = call + "outer(inner(a, b), ".len();
    let signature = find_signature(&SOURCE[..outer_slot], outer_slot).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(
        signature.label,
        "fn outer(first: (i32, i32), flag: bool) -> (i32, i32)"
    );
    assert_eq!(
        signature.documentation.as_deref(),
        Some("Select the first pair.")
    );
    let labels = signature
        .parameters
        .iter()
        .map(|parameter| &signature.label[parameter.label.start..parameter.label.end])
        .collect::<Vec<_>>();
    assert_eq!(labels, ["first: (i32, i32)", "flag: bool"]);

    let inner_slot = call + "outer(inner(a, ".len();
    let signature = find_signature(SOURCE, inner_slot).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(signature.label, "fn inner(a: i32, b: i32) -> (i32, i32)");
    let after_call = call + "outer(inner(a, b), true)".len();
    assert!(find_signature(SOURCE, after_call).is_none());

    // Keep the outer target valid: an unresolved inner callee must not pick it.
    let unresolved = SOURCE.replacen("outer(inner(a, b)", "outer(other(a, b)", 1);
    assert!(find_signature(&unresolved, inner_slot).is_none());
}

#[test]
fn trait_method_slots_omit_the_checked_receiver() {
    let source = include_str!("../../../tests/fixtures/native-signature-help.kgr");
    let cursor = source.find("verify(1)").unwrap() + "verify(".len();
    let signature = find_signature(source, cursor).unwrap();
    assert_eq!(signature.label, "fn verify(flag: bool) -> i32");
    assert_eq!(signature.parameters.len(), 1);
    assert_eq!(signature.active_parameter, 0);
}
