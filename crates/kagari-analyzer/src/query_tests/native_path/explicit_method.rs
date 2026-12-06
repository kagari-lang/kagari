use super::{inputs, insert_client, insert_left, left_method};
use crate::AnalyzerQueries;
use crate::file::FileQueries;
use kagari_base::span::Span;
use kagari_sema::{db::SemanticDb, declarations::DeclarationId};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::{scalar::BuiltinType, ty::Ty};

const CLIENT: &str = include_str!("../../../tests/fixtures/explicit-path-method.kgr");

#[test]
fn explicitly_declared_host_method_does_not_create_index_or_virtual_members() {
    const PROVIDER: &str = include_str!("../../../tests/fixtures/explicit-path-provider.kgr");
    let method_path = left_method("read_selected");
    let mut sources = SourceDatabase::default();
    let root = insert_client(&mut sources, "client.kgr", CLIENT);
    let provider = insert_left(&mut sources, PROVIDER);
    let snapshot = SemanticDb::default()
        .snapshot(inputs(&sources), &Default::default())
        .unwrap();
    let client = snapshot.source(root).unwrap();
    let start = PROVIDER.find("fn read_selected(").unwrap() + "fn ".len();
    let location = snapshot
        .source(provider)
        .unwrap()
        .span(Span::new(start, start + "read_selected".len()));
    let file = snapshot.module(root).unwrap();
    let queries = FileQueries::new(file, &Default::default()).unwrap();
    let offset = CLIENT.find("read_selected(").unwrap();
    let target = snapshot
        .queries()
        .definition_at(root, offset, &Default::default())
        .unwrap()
        .unwrap();
    let expected = DeclarationId::Definition(method_path);
    assert_eq!(target.id, expected);
    assert_eq!(target.source_location(), location);
    let signature = queries.call_signature_at(offset).unwrap();
    assert_eq!(signature.declaration, expected);
    assert_eq!(signature.result, Ty::builtin(BuiltinType::I32));

    let index = CLIENT.find("item[index]").unwrap();
    let bracket = index + "item".len();
    let virtual_member = CLIENT.find(".selected").unwrap() + 1;
    for offset in [bracket, virtual_member] {
        assert!(queries.field_at(offset).is_none());
        assert!(
            snapshot
                .queries()
                .definition_at(root, offset, &Default::default())
                .unwrap()
                .is_none()
        );
    }
    let argument = snapshot
        .queries()
        .definition_at(root, bracket + 1, &Default::default())
        .unwrap()
        .unwrap();
    let parameter = CLIENT.rfind("index: i32").unwrap();
    assert_eq!(
        argument.source_location(),
        client.span(Span::new(parameter, parameter + "index".len()))
    );
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(
        diagnostics.iter().any(
            |d| matches!(d.kind, DiagnosticKind::InvalidIndexTarget { .. })
                && d.span == Some(Span::new(index, index + "item[index]".len()))
        ),
        "{diagnostics:?}"
    );
}
