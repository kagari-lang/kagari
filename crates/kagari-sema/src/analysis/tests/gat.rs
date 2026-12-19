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
fn family_results_and_predicate_subjects_require_valid_applications() {
    let text = include_str!("../../../tests/fixtures/analysis/gat-requirements.kgr");
    let source = SourceFile::new("gat-requirements.kgr", text);
    let result = analyze_with_standard(&source).unwrap();
    let diagnostics = result.diagnostics();
    assert_eq!(diagnostics.len(), 6, "{diagnostics:?}");
    let mut rejected_owners = text
        .match_indices("Restricted<U>")
        .take(3)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| matches!(&d.kind,
                DiagnosticKind::InvalidAssociatedType { name, reason }
                    if name == "Value" && reason.contains("projection receiver")
            ))
            .count(),
        2,
        "{diagnostics:?}"
    );
    for diagnostic in diagnostics {
        let span = diagnostic.span.unwrap();
        let fragment = &text[span.start..span.end];
        match &diagnostic.kind {
            DiagnosticKind::InvalidAssociatedType { name, reason } if name == "Input" => {
                assert!(reason.contains("input does not satisfy"), "{diagnostic:?}");
                assert_eq!(fragment, "F::Input<U>");
            }
            DiagnosticKind::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } => {
                assert_eq!((type_name.as_str(), trait_name.as_str()), ("U", "Marker"));
                assert_eq!(fragment, "Restricted<U>");
                rejected_owners.retain(|start| *start != span.start);
            }
            DiagnosticKind::InvalidAssociatedType { name, .. } if name == "Value" => {}
            other => panic!("unexpected application error {other:?}"),
        }
    }
    assert!(rejected_owners.is_empty(), "{rejected_owners:?}");
    assert!(result.into_codegen().is_err());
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
