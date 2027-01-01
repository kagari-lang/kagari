use crate::{Declarations, declaration::Kind, syntax::Shape};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::item::function::FunctionImplementation;
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileSpan, source::SourceFile, source_database::SourceSnapshot};
use kagari_types::visibility::Visibility;
use std::sync::Arc;

const SOURCE: &str = include_str!("../../tests/fixtures/inventory.kgr");

fn text(site: FileSpan) -> &'static str {
    &SOURCE[site.range.start..site.range.end]
}

#[test]
fn inventory_preserves_written_types_and_member_ownership_without_resolution() {
    let cancel = CancellationToken::default();
    let input = Arc::new(SourceFile::new("inventory.kgr", SOURCE));
    let project = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(input.clone()), &cancel)
        .unwrap();
    let inventory =
        Declarations::for_package(&project, input.module_identity().package(), &cancel).unwrap();
    let module = inventory.modules().next().unwrap();
    let group = module.imports().next().unwrap();
    let imports = group.leaves().collect::<Vec<_>>();
    assert_eq!(imports.len(), 2);
    assert_eq!(imports[0].0.local_name(), Some("Reader"));
    assert_eq!(imports[0].0.path.segments().as_slice(), ["api", "Read"]);
    assert_eq!(imports[0].0.visibility, Visibility::Public);
    assert_eq!(imports[1].0.local_name(), None);
    assert_eq!(text(imports[0].1), "Read as Reader");
    assert_eq!(text(imports[1].1), "detail::*");
    assert!(group.attributes().one("codec::imports").unwrap().is_some());

    let items = module.declarations().collect::<Vec<_>>();
    assert_eq!(
        items
            .iter()
            .map(|d| d.name().unwrap_or("impl"))
            .collect::<Vec<_>>(),
        [
            "Marker", "Row", "Entry", "Callback", "Read", "impl", "BASE", "COUNTER", "External",
            "Handle", "next", "inspect"
        ]
    );
    assert!(matches!(
        items[0].kind(),
        Kind::Struct {
            is_unit: true,
            is_value: true
        }
    ));
    let row = items[1];
    let parameter = row.generics().parameters().next().unwrap();
    assert_eq!(parameter.name(), "T");
    assert_eq!(parameter.bounds().next().unwrap().text(), "Reader");
    let fields = row.fields().collect::<Vec<_>>();
    assert_eq!(fields[0].name(), "item");
    assert_eq!(fields[0].visibility(), Visibility::Private);
    assert!(fields[0].writeability().is_val());
    assert!(fields[1].writeability().is_var());
    assert_eq!(fields[1].ty().text(), "i32");

    let variants = items[2].variants().collect::<Vec<_>>();
    assert_eq!(variants.len(), 3);
    assert!(items[2].attributes().iter().next().is_none());
    for (variant, expected) in variants.iter().zip(["empty", "value", "pair"]) {
        assert_eq!(variant.owner().span(), items[2].span());
        let attrs = variant.attributes();
        let rename = attrs.one("codec::rename").unwrap().unwrap();
        assert_eq!(rename.positional::<String>(0).unwrap(), expected);
        assert_eq!(
            text(rename.span()),
            format!(r#"#[codec::rename("{expected}")]"#)
        );
        assert_eq!(attrs.owner_span(), variant.span());
        assert!(text(variant.span()).starts_with(text(rename.span())));
        assert_eq!(
            attrs.in_namespace("editor").count(),
            usize::from(expected == "pair")
        );
    }
    assert_eq!(
        variants[2]
            .attributes()
            .iter()
            .map(|a| a.path())
            .collect::<Vec<_>>(),
        ["codec::rename", "editor::hidden"]
    );
    assert_eq!(variants[0].payload().len(), 0);
    assert_eq!(variants[1].payload().next().unwrap().0, None);
    assert_eq!(variants[2].name(), "Pair");
    assert_eq!(
        variants[2]
            .payload()
            .map(|(label, ty)| (label, ty.text()))
            .collect::<Vec<_>>(),
        [(Some("key"), "i32"), (Some("item"), "T")]
    );
    let Kind::TypeAlias {
        target: Some(callback),
    } = items[3].kind()
    else {
        panic!("callback alias")
    };
    let Shape::Function { parameters, result } = callback.shape() else {
        panic!("function type")
    };
    let mut params = parameters.iter();
    assert!(matches!(params.next().unwrap().shape(), Shape::Array(ty) if ty.text() == "i32"));
    assert!(
        matches!(params.next().unwrap().shape(), Shape::Tuple(types) if types.iter().len() == 2)
    );
    assert_eq!(result.text(), "bool");

    let contract = items[4];
    assert_eq!(
        contract.supertraits().next().unwrap().text(),
        "api::Base<i32>"
    );
    let limit = contract.associated_consts().next().unwrap();
    assert_eq!(limit.initializer().map(text), Some("4"));
    assert!(limit.attributes().one("codec::limit").unwrap().is_some());
    let member = contract.associated_types().next().unwrap();
    assert!(member.attributes().one("codec::element").unwrap().is_some());
    assert_eq!(member.bounds().next().unwrap().text(), "api::Base<U>");
    assert!(member.ty().is_none());
    let mut methods = contract.methods();
    let required = methods.next().unwrap();
    assert!(matches!(
        required.kind(),
        Kind::Function {
            implementation: FunctionImplementation::Required,
            ..
        }
    ));
    assert!(required.parameters().next().unwrap().ty.is_none());
    assert!(matches!(
        methods.next().unwrap().kind(),
        Kind::Function {
            implementation: FunctionImplementation::Script,
            ..
        }
    ));

    let implementation = items[5];
    assert!(
        matches!(implementation.kind(), Kind::Impl { trait_ref: Some(t), receiver: Some(r) } if t.text() == "Read" && r.text() == "Row<T>")
    );
    let predicate = implementation.generics().predicates().next().unwrap();
    assert_eq!(predicate.subject().text(), "T");
    assert_eq!(predicate.bounds().next().unwrap().text(), "api::Ready");
    assert_eq!(
        implementation
            .associated_types()
            .next()
            .unwrap()
            .ty()
            .unwrap()
            .text(),
        "U"
    );
    let read = implementation.methods().next().unwrap();
    assert!(read.attributes().one("codec::method").unwrap().is_some());
    assert_eq!(read.owner().unwrap().span(), implementation.span());
    assert_eq!(
        read.generics()
            .parameters()
            .map(|p| p.name())
            .collect::<Vec<_>>(),
        ["V"]
    );
    assert!(read.parameters().next().unwrap().is_receiver());
    assert_eq!(read.parameters().nth(1).unwrap().ty.unwrap().text(), "V");

    assert!(matches!(items[6].kind(), Kind::Const { initializer, .. } if text(initializer) == "2"));
    assert!(
        matches!(items[7].kind(), Kind::Static { initializer: Some(site), writeability, .. } if text(site) == "3" && writeability.is_var())
    );
    assert!(matches!(
        items[8].kind(),
        Kind::NativeType { is_host: true }
    ));
    assert_eq!(items[8].fields().next().unwrap().name(), "code");
    assert!(matches!(
        items[9].kind(),
        Kind::NativeType { is_host: false }
    ));
    assert!(matches!(
        items[10].kind(),
        Kind::Function {
            implementation: FunctionImplementation::Native,
            ..
        }
    ));
    let inspect = items[11];
    assert!(matches!(
        inspect.kind(),
        Kind::Function {
            is_async: true,
            result: None,
            ..
        }
    ));
    let bound = inspect
        .generics()
        .parameters()
        .next()
        .unwrap()
        .bounds()
        .next()
        .unwrap();
    assert!(
        matches!(bound.shape(), Shape::Generic { arguments, .. } if arguments.iter().next().unwrap().0 == Some("Item"))
    );
    let entry = inspect.parameters().next().unwrap().ty.unwrap();
    assert!(
        matches!(entry.shape(), Shape::Projection { member: "Entry", receiver, trait_ref, arguments }
        if receiver.text() == "T" && trait_ref.text() == "api::Family<i32>" && arguments.iter().len() == 1)
    );
    assert!(project.signature_reuse().is_none());
    assert!(project.modules().all(|m| m.checked_analysis().is_none()));
}
