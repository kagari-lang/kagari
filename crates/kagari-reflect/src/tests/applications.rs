use crate::{
    Declarations,
    declaration::{Declaration, Kind},
    semantics::{QueryError, names::Lookup},
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
    typeck::table::ResolvedTypeTarget,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{names::NameNamespace, ty::TyKind};

const SOURCE: &str = include_str!("../../tests/fixtures/applications.kgr");

fn capture(
    sources: &mut SourceDatabase,
    db: &mut SemanticDb,
    text: &str,
    cancel: &CancellationToken,
) -> ProjectView {
    sources
        .set("source.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    db.snapshot(sources.snapshot(), cancel).unwrap()
}

fn inventory<'a>(project: &'a ProjectView, cancel: &CancellationToken) -> Declarations<'a> {
    let package = project.modules().next().unwrap().identity().package();
    Declarations::for_package(project, package, cancel).unwrap()
}

fn named<'a>(items: &Declarations<'a>, name: &str) -> Declaration<'a> {
    items
        .items()
        .find(|item| item.name() == Some(name))
        .unwrap()
}

#[test]
fn reexport_edits_change_field_identity_without_changing_its_spelling() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let first = capture(&mut sources, &mut db, SOURCE, &cancel);
    let before = inventory(&first, &cancel);
    let checked = before.signatures(&cancel).unwrap();
    let root = before.modules().next().unwrap();
    let lookup = |path, namespace| checked.lookup(root, path, namespace, &cancel).unwrap();
    let Lookup::Definition(left) = lookup("api::Element", NameNamespace::Type) else {
        panic!("missing public re-export")
    };
    assert!(left.module().path_eq(&["left"]));
    assert_eq!(
        lookup("Element", NameNamespace::Value),
        Lookup::UnitConstructor(left)
    );
    assert_eq!(
        lookup("left::Hidden", NameNamespace::Type),
        Lookup::Inaccessible
    );
    assert_eq!(lookup("left::Absent", NameNamespace::Type), Lookup::Missing);
    let selected = named(&before, "Owner").fields().nth(1).unwrap().ty();
    let original = checked.applied_fields(selected, &cancel).unwrap().unwrap();
    assert_eq!(original[0].ty.nominal_identity().unwrap().0, left);

    let edit = SOURCE.replace("crate::left::Leaf", "crate::right::Leaf");
    let second = capture(&mut sources, &mut db, &edit, &cancel);
    let after = inventory(&second, &cancel);
    let changed = after.signatures(&cancel).unwrap();
    let field = named(&after, "Owner").fields().nth(1).unwrap().ty();
    assert_eq!(selected.text(), field.text());
    let new_fields = changed.applied_fields(field, &cancel).unwrap().unwrap();
    let right = new_fields[0].ty.nominal_identity().unwrap().0;
    assert!(right.module().path_eq(&["right"]));
    assert_ne!(left, right);
    assert!(matches!(
        changed.resolve(selected, &cancel),
        Err(QueryError::ForeignSnapshot)
    ));
    assert_eq!(
        checked.applied_fields(selected, &cancel).unwrap().unwrap()[0].ty,
        original[0].ty
    );
    assert!(second.modules().all(|m| m.checked_analysis().is_none()));
}

#[test]
fn applied_fields_preserve_alias_identity_open_binders_and_recursion() {
    let cancel = CancellationToken::default();
    let view = capture(
        &mut SourceDatabase::default(),
        &mut SemanticDb::default(),
        SOURCE,
        &cancel,
    );
    let items = inventory(&view, &cancel);
    let checked = items.signatures(&cancel).unwrap();
    let link = named(&items, "Link");
    let owner = named(&items, "Owner");
    let alias = named(&items, "Wrapped");
    let link_id = checked.definition(link, &cancel).unwrap();
    let owner_id = checked.definition(owner, &cancel).unwrap();
    let alias_id = checked.definition(alias, &cancel).unwrap();

    for (record, id) in [(owner, owner_id), (link, link_id), (alias, alias_id)] {
        let param = record.generics().parameters().next().unwrap();
        assert_eq!(param.name(), "T");
        let binding = checked.binder(param, &cancel).unwrap();
        assert!(
            matches!(&binding.id, DeclarationId::GenericParameter { owner, position: 0 } if owner == id)
        );
    }
    let written = owner.fields().next().unwrap().ty();
    let resolved = checked.resolve(written, &cancel).unwrap();
    assert!(matches!(&resolved.target, Some(ResolvedTypeTarget::Source(id)) if id == alias_id));
    assert_eq!(resolved.ty.nominal_identity().unwrap().0, link_id);
    let template = checked.alias(alias, &cancel).unwrap().unwrap();
    assert_eq!(template.target.nominal_identity().unwrap().0, link_id);
    assert_eq!(
        template.parameters[0].identity().owner.authored(),
        Some(alias_id)
    );
    let fields = checked.applied_fields(written, &cancel).unwrap().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].field.name, "value");
    assert_eq!(
        checked
            .field_definition(link.fields().next().unwrap(), &cancel)
            .unwrap(),
        &fields[0].field.id
    );
    assert!(
        matches!(fields[0].field.ty.kind(), TyKind::Parameter(p) if p.owner.authored() == Some(link_id))
    );
    assert!(
        matches!(fields[0].ty.kind(), TyKind::Parameter(p) if p.owner.authored() == Some(owner_id))
    );
    assert_eq!(fields[1].field.name, "next");
    assert_eq!(fields[1].ty, resolved.ty);

    let choice = named(&items, "Choice");
    let full = choice.variants().nth(1).unwrap();
    let variant = checked.variant_definition(full, &cancel).unwrap();
    assert_eq!(
        variant.parent(),
        Some(checked.definition(choice, &cancel).unwrap())
    );
    let bounds = checked
        .type_bounds(named(&items, "Tagged"), &cancel)
        .unwrap()
        .unwrap();
    let tag = checked.definition(named(&items, "Tag"), &cancel).unwrap();
    assert_eq!(&bounds.values().next().unwrap()[0].declaration, tag);
    assert!(view.modules().all(|m| m.checked_analysis().is_none()));
}

#[test]
fn method_binders_do_not_capture_impl_receivers_or_associated_projections() {
    let cancel = CancellationToken::default();
    let view = capture(
        &mut SourceDatabase::default(),
        &mut SemanticDb::default(),
        SOURCE,
        &cancel,
    );
    let items = inventory(&view, &cancel);
    let checked = items.signatures(&cancel).unwrap();
    let owner_id = checked.definition(named(&items, "Owner"), &cancel).unwrap();
    let implementation = items
        .items()
        .find(|d| {
            matches!(
                d.kind(),
                Kind::Impl {
                    trait_ref: None,
                    ..
                }
            )
        })
        .unwrap();
    let method = implementation.methods().next().unwrap();
    let signature = checked.callable(method, &cancel).unwrap().unwrap();
    assert_eq!(signature.generics().len(), 2);
    assert_eq!(
        signature
            .parameters()
            .next()
            .unwrap()
            .1
            .nominal_identity()
            .unwrap()
            .0,
        owner_id
    );
    assert!(
        matches!(signature.result().kind(), TyKind::Tuple(pair) if pair.len() == 2 && pair[0] != pair[1])
    );
    let copy = implementation.methods().nth(1).unwrap();
    let Kind::Impl {
        receiver: Some(receiver),
        ..
    } = implementation.kind()
    else {
        panic!("expected Owner<T>");
    };
    let contract = checked.callable(copy, &cancel).unwrap().unwrap();
    let mut params = contract.parameters();
    let self_ty = params.next().unwrap().1;
    let local_t = params.next().unwrap().1;
    let copy_id = checked.definition(copy, &cancel).unwrap();
    assert!(matches!(local_t.kind(), TyKind::Parameter(p) if p.owner.authored() == Some(copy_id)));
    let impl_id = checked.definition(implementation, &cancel).unwrap();
    assert!(matches!(self_ty.kind(), TyKind::Struct(n)
        if matches!(n.arguments[0].kind(), TyKind::Parameter(p) if p.owner.authored() == Some(impl_id))));
    assert_eq!(self_ty, contract.result(), "Self must use the impl binder");
    assert_eq!(self_ty, &checked.resolve(receiver, &cancel).unwrap().ty);
    let source = named(&items, "Source");
    let output = source.associated_types().next().unwrap();
    let output_id = checked.associated_type_definition(output, &cancel).unwrap();
    let concrete = items
        .items()
        .find(|d| {
            matches!(
                d.kind(),
                Kind::Impl {
                    trait_ref: Some(_),
                    ..
                }
            )
        })
        .unwrap();
    let concrete_id = checked.definition(concrete, &cancel).unwrap();
    let project = concrete.methods().next().unwrap();
    let Kind::Function {
        result: Some(result),
        ..
    } = project.kind()
    else {
        panic!("expected Self::Output");
    };
    let projection = checked.resolve(result, &cancel).unwrap();
    assert!(
        matches!(&projection.target, Some(ResolvedTypeTarget::AssociatedType(id)) if id == output_id)
    );
    let TyKind::Projection {
        receiver,
        interface,
        ..
    } = projection.ty.kind()
    else {
        panic!("expected an open projection, got {:?}", projection.ty);
    };
    assert!(
        matches!(interface.arguments[0].kind(), TyKind::Parameter(p) if p.owner.authored() == Some(concrete_id))
    );
    assert_eq!(
        receiver.as_ref(),
        checked
            .callable(project, &cancel)
            .unwrap()
            .unwrap()
            .parameters()
            .next()
            .unwrap()
            .1
    );
    assert!(view.modules().all(|m| m.checked_analysis().is_none()));
}

#[test]
fn cyclic_aliases_report_the_signature_error_without_expansion() {
    let cancel = CancellationToken::default();
    let view = capture(
        &mut SourceDatabase::default(),
        &mut SemanticDb::default(),
        "type Cycle = Cycle;",
        &cancel,
    );
    let items = inventory(&view, &cancel);
    let Err(QueryError::Invalid(errors)) = items.signatures(&cancel) else {
        panic!("cycle admitted into checked view")
    };
    assert!(
        errors
            .iter()
            .flat_map(|e| e.diagnostics)
            .any(|d| matches!(&d.kind,
        DiagnosticKind::InvalidTypeAlias { reason, .. } if reason.contains("cyclic")))
    );
    assert_eq!(named(&items, "Cycle").name(), Some("Cycle"));
}
