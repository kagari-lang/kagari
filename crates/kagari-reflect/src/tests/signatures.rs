use crate::{Declarations, declaration::Kind, semantics::QueryError, syntax::WrittenType};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{ptr, sync::Arc};

fn project(source: &str, cancel: &CancellationToken) -> ProjectView {
    let input = Arc::new(SourceFile::new("root.kgr", source));
    SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(input), cancel)
        .unwrap()
}

fn inventory<'a>(project: &'a ProjectView, cancel: &CancellationToken) -> Declarations<'a> {
    let package = project.modules().next().unwrap().identity().package();
    Declarations::for_package(project, package, cancel).unwrap()
}

fn field_type<'a>(inventory: &Declarations<'a>) -> WrittenType<'a> {
    inventory
        .structs()
        .next()
        .unwrap()
        .fields()
        .next()
        .unwrap()
        .ty()
}

#[test]
fn checked_signatures_are_lazy_retriable_and_bound_to_one_snapshot() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../tests/fixtures/signatures.kgr");
    let first = project(source, &cancel);
    let declarations = inventory(&first, &cancel);
    let written = field_type(&declarations);
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        declarations.signatures(&stopped),
        Err(QueryError::Analysis(AnalysisError::Cancelled))
    ));
    assert!(first.signature_reuse().is_none());

    let checked = declarations.signatures(&cancel).unwrap();
    let ty = checked.resolve(written, &cancel).unwrap();
    assert_eq!(ty.ty, Ty::builtin(BuiltinType::I32));
    assert!(first.signature_reuse().is_some());
    assert!(matches!(
        checked.resolve(written, &stopped),
        Err(QueryError::Analysis(AnalysisError::Cancelled))
    ));

    let shared = first.clone();
    let shared_field = field_type(&inventory(&shared, &cancel));
    assert!(ptr::eq(ty, checked.resolve(shared_field, &cancel).unwrap()));
    let other = project(source, &cancel);
    let foreign = field_type(&inventory(&other, &cancel));
    assert!(matches!(
        checked.resolve(foreign, &cancel),
        Err(QueryError::ForeignSnapshot)
    ));
    assert!(other.signature_reuse().is_none());
    assert!(first.modules().all(|m| m.checked_analysis().is_none()));

    // A subsequent normal body check still diagnoses the missing helper.
    let function = declarations.functions().next().unwrap();
    let body = function.module().view.analyze(&cancel).unwrap();
    assert!(
        body.diagnostics().iter().any(
            |d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "generated")
        )
    );
}

#[test]
fn unresolved_constant_annotations_never_escape_as_checked_types() {
    let cancel = CancellationToken::default();
    let view = project("const LIMIT: Missing = 42;", &cancel);
    let declarations = inventory(&view, &cancel);
    let Kind::Const {
        ty: Some(written), ..
    } = declarations.items().next().unwrap().kind()
    else {
        panic!("expected the written annotation");
    };
    let checked = declarations.signatures(&cancel).unwrap();
    assert!(
        matches!(checked.resolve(written, &cancel), Err(QueryError::Unavailable(site)) if site == written.span())
    );
    assert!(view.modules().all(|m| m.checked_analysis().is_none()));
}

#[test]
fn invalid_sibling_blocks_the_shared_view_but_keeps_written_facts() {
    let cancel = CancellationToken::default();
    let first = project(
        include_str!("../../tests/fixtures/missing-type.kgr"),
        &cancel,
    );
    let declarations = inventory(&first, &cancel);
    let Err(QueryError::Invalid(failures)) = declarations.signatures(&cancel) else {
        panic!("recovered type escaped signature validation");
    };
    let sibling = failures
        .iter()
        .find(|failure| failure.source.module_identity().path_eq(&["sibling"]))
        .unwrap();
    let diagnostic = sibling.diagnostics.iter().find(|d| matches!(&d.kind, DiagnosticKind::UnknownType { type_name, .. } if type_name == "Generated")).unwrap();
    let span = diagnostic.span.unwrap();
    assert_eq!(&sibling.source.text()[span.start..span.end], "Generated");
    assert_eq!(field_type(&declarations).text(), "i32");
    assert!(first.modules().all(|m| m.checked_analysis().is_none()));
}
