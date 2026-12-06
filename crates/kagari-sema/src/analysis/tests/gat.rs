use crate::tests::analyze_with_standard;
use kagari_source::diagnostic::{DiagnosticKind, TypePosition};
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/analysis/gat.kgr");

#[test]
fn generic_associated_types_preserve_member_arguments_and_normalize_static_calls() {
    let source = SourceFile::new("gat.kgr", SOURCE);
    let result = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    let function = facts
        .typed
        .signatures
        .functions()
        .iter()
        .find(|function| {
            function.name == "make" && !function.params.iter().any(|param| param.name == "self")
        })
        .unwrap();
    assert!(
        matches!((function.return_type).kind(), TyKind::Projection { arguments, .. } if arguments == &[Ty::builtin(BuiltinType::I32)])
    );
}

#[test]
fn qualified_projection_member_rejects_associated_equality_arguments() {
    let projection = "<T as Family>::Item<i32, Bogus = bool>";
    let text = SOURCE.replace("<T as Family>::Item<i32>", projection);
    let source = SourceFile::new("gat.kgr", &text);
    let result = analyze_with_standard(&source).unwrap();
    assert!(
        result.diagnostics().iter().any(|diagnostic| {
            let Some(span) = diagnostic.span else {
                return false;
            };
            matches!(&diagnostic.kind, DiagnosticKind::UnknownType {
            type_name, function_name, position: TypePosition::Return,
        } if type_name == projection && function_name == "make"
            && &text[span.start..span.end] == projection)
        }),
        "{:?}",
        result.diagnostics()
    );
    assert!(result.into_codegen().is_err());
}
