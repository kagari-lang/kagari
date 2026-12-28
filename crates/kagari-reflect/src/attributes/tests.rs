use super::AttributeErrorKind;
use crate::Declarations;
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::attribute::{AttributeForm, AttributeValue};
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileSpan, source::SourceFile, source_database::SourceSnapshot};
use std::sync::Arc;

const SOURCE: &str = include_str!("../../tests/fixtures/attributes.kgr");

#[test]
fn reads_borrowed_attributes_and_reports_the_corresponding_sites() {
    let cancel = CancellationToken::default();
    let input = Arc::new(SourceFile::new("request.kgr", SOURCE));
    let snapshot = SourceSnapshot::single_file(input.clone());
    let project = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
    let selection =
        Declarations::for_package(&project, input.module_identity().package(), &cancel).unwrap();
    let text = |span: FileSpan| {
        assert_eq!(span.file, input.id());
        assert_eq!(span.revision, input.revision());
        &SOURCE[span.range.start..span.range.end]
    };

    let request = selection.structs().next().unwrap();
    let attrs = request.attributes();
    assert_eq!(
        attrs
            .in_namespace("rpc")
            .map(|a| a.path())
            .collect::<Vec<_>>(),
        ["rpc::marker", "rpc::route", "rpc::tag", "rpc::tag"]
    );
    assert!(attrs.one("rpc::field").unwrap().is_none());
    let marker = attrs.one("rpc::marker").unwrap().unwrap();
    assert_eq!(
        marker.get::<bool>("key").unwrap_err().kind,
        AttributeErrorKind::ExpectedList
    );
    let empty = attrs.one("rpc2::marker").unwrap().unwrap();
    assert_eq!(empty.get::<bool>("key").unwrap(), None);
    assert_eq!(
        empty.positional::<bool>(0).unwrap_err().kind,
        AttributeErrorKind::MissingPosition(0)
    );
    let route = attrs.one("rpc::route").unwrap().unwrap();
    assert_eq!(route.positional::<String>(0).unwrap(), "名字");
    assert!(route.positional::<bool>(1).unwrap());
    assert_eq!(route.require::<u32>("id").unwrap(), 7);
    assert_eq!(route.get::<u64>("timeout").unwrap(), None);
    let missing = route.require::<u64>("timeout").unwrap_err();
    assert_eq!(
        missing.kind,
        AttributeErrorKind::MissingKey("timeout".into())
    );
    assert_eq!(missing.span, route.span());
    let tags = route.arguments().unwrap().last().unwrap();
    assert_eq!(text(tags.span), "tags = [kind::Red, other = 3]");
    let AttributeValue::List(entries) = tags.value else {
        panic!("expected a nested list")
    };
    assert_eq!(entries[0].value, AttributeValue::Path("kind::Red".into()));
    assert_eq!(entries[1].name.as_deref(), Some("other"));

    let duplicate = attrs.one("rpc::tag").unwrap_err();
    assert_eq!(
        duplicate.kind,
        AttributeErrorKind::DuplicateAttribute("rpc::tag".into())
    );
    assert_eq!(text(duplicate.first.unwrap()), r#"#[rpc::tag("first")]"#);
    assert_eq!(text(duplicate.span), r#"#[rpc::tag("second")]"#);
    let function = selection.functions().next().unwrap().attributes();
    let repeated = function
        .one("rpc::route")
        .unwrap()
        .unwrap()
        .require::<u32>("id")
        .unwrap_err();
    assert_eq!(repeated.kind, AttributeErrorKind::DuplicateKey("id".into()));
    assert_eq!(text(repeated.first.unwrap()), "id = 11");
    assert_eq!(text(repeated.span), "id = 17");

    let field = |index: usize| request.fields().nth(index).unwrap().attributes();
    let range = field(0).one("rpc::range").unwrap().unwrap();
    assert_eq!(range.require::<u8>("low").unwrap(), u8::MAX);
    let overflow = range.get::<u8>("high").unwrap_err();
    assert_eq!(overflow.kind, AttributeErrorKind::ExpectedLiteral("u8"));
    assert_eq!(text(overflow.span), "high = 256u8");
    for key in ["high", "overflow", "mismatch", "text"] {
        assert_eq!(
            range.get::<u32>(key).unwrap_err().kind,
            AttributeErrorKind::ExpectedLiteral("u32")
        );
    }
    let assigned = field(1).one("rpc::field").unwrap().unwrap();
    assert!(
        matches!(assigned.form(), AttributeForm::Value(AttributeValue::Literal(text)) if text == r#""payload""#)
    );
    assert_eq!(
        assigned.positional::<String>(0).unwrap_err().kind,
        AttributeErrorKind::ExpectedList
    );
    assert!(project.signature_reuse().is_none());
}
