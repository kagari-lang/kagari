//! Canonical bundled roles and forwarders, checked from their authored source.

use super::tests::assert_clean;
use crate::{
    db::{ModuleView, SemanticDb},
    resolver::resolved::ResolvedName,
    tests::{edit_source, with_standard_sources},
    typeck::table::ResolvedInterfaceImplementation,
};
use kagari_base::identity::DefinitionKind;
use kagari_core_source::packaged_modules;
use kagari_hir::hir::item::Item;
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_types::{
    language::{Protocol, binding, role::LangRole},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::sync::Arc;

/// Check both forwarders against their authored trait member and generic obligation.
fn check_forwarding_declarations(file: ModuleView<'_>) {
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let definitions = file.declarations();
    let root = definitions.source_root(&Protocol::From.module()).unwrap();
    for (trait_name, method_name) in [("Into", "into"), ("TryInto", "try_into")] {
        let interface = definitions
            .member(root, DefinitionKind::Trait, trait_name, 0)
            .unwrap()
            .clone();
        let mut candidates = facts.aggregates.implementations().filter(|i| {
            i.trait_type.declaration == interface && i.id.module() == &Protocol::From.module()
        });
        let signature = candidates.next().unwrap();
        assert!(candidates.next().is_none());
        let member = definitions
            .member(&interface, DefinitionKind::Method, method_name, 0)
            .unwrap()
            .clone();
        let method = definitions
            .member(&signature.id, DefinitionKind::Method, method_name, 0)
            .unwrap();
        assert_eq!(signature.methods[&member], method.clone());
        let actual = facts
            .typed
            .signatures
            .functions()
            .iter()
            .find(|f| facts.declarations.definition(ResolvedName::Function(f.id)) == Some(method))
            .unwrap();
        assert_eq!(actual.bounds, signature.bounds);
        assert_eq!(actual.bounds.values().map(Vec::len).sum::<usize>(), 1);
    }
}

#[test]
fn authored_foundation_roles_and_forwarders_control_application() {
    let source = Arc::new(SourceFile::new(
        "foundation.kgr",
        include_str!("../../../tests/fixtures/analysis/external/foundation_client.kgr"),
    ));
    let root = source.id();
    let sources = with_standard_sources(SourceSnapshot::single_file(source));
    let mut db = SemanticDb::default();
    let cancel = Default::default();
    let fingerprint = db.environment_fingerprint(&cancel).unwrap();
    let snapshot = db.snapshot(sources.clone(), &cancel).unwrap();
    assert_clean(&snapshot);
    let convert = packaged_modules()
        .iter()
        .find(|m| m.module_identity() == &Protocol::From.module())
        .unwrap();
    check_forwarding_declarations(snapshot.module(convert.id()).unwrap());
    let roles = snapshot
        .modules()
        .map(|file| {
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .declarations
                .language_items()
                .len()
        })
        .sum::<usize>();
    assert_eq!(roles, LangRole::ALL.len());
    let file = snapshot.module(root).unwrap();
    {
        let result = file
            .declarations()
            .canonical_source_name(&binding::result_declaration())
            .unwrap();
        let result = file
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .aggregates
            .enumerations()
            .find(|item| &item.id == result)
            .unwrap();
        assert_eq!(
            result
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            ["Ok", "Err"]
        );
    }
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let table = facts.typed.type_table();
    let expressions = &facts.lowered.module.nodes;
    let iterations: Vec<_> = expressions
        .expressions()
        .filter_map(|(id, _)| table.iteration(id))
        .collect();
    assert_eq!(iterations.len(), 3);
    let iterable = Protocol::Iterable.definition();
    let iterator = Protocol::Iterator.definition();
    let item = Ty::builtin(BuiltinType::I32);
    let next_item = file
        .declarations()
        .member(&iterator, DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let iter = file
        .declarations()
        .member(&iterable, DefinitionKind::AssociatedType, "Iter", 0)
        .unwrap();
    for iteration in &iterations {
        assert_eq!(iteration.into_interface.declaration, iterable);
        assert_eq!(iteration.next_interface.declaration, iterator);
        assert_eq!(iteration.next_interface.associated_types[next_item], item);
        assert_eq!(iteration.item, item);
    }
    let [mapped, generic, erased] = iterations.as_slice() else {
        unreachable!()
    };
    assert!(matches!(mapped.iterator.kind(), TyKind::Struct(ty)
        if ty.declaration.name() == Some("MapIterator")));
    assert_eq!(
        mapped.into_interface.associated_types[iter],
        mapped.iterator
    );
    assert!(matches!(generic.iterator.kind(),
        TyKind::Projection { receiver, interface, member, arguments }
        if matches!(receiver.kind(), TyKind::Parameter(_))
            && interface.declaration == iterable && member == iter && arguments.is_empty()));
    assert_eq!(
        erased.iterator,
        Ty::interface(erased.next_interface.clone())
    );
    assert_eq!(
        erased.into_interface.associated_types[iter],
        erased.iterator
    );
    assert!(
        expressions
            .expressions()
            .filter_map(|(id, _)| table.interface_coercion(id))
            .any(|coercion| {
                matches!(
                    coercion.implementation,
                    ResolvedInterfaceImplementation::Upcast
                ) && coercion.interface_type.declaration.name() == Some("List")
            })
    );

    let ops = packaged_modules()
        .iter()
        .find(|m| *m.module_identity() == Protocol::Add.module())
        .unwrap()
        .clone();
    let (altered, _) = edit_source(&sources, &ops, |text| {
        let method = text.find("    fn add(self, rhs: Rhs)").unwrap();
        let result = method + text[method..].find(" -> ").unwrap();
        let end = result + text[result..].find(';').unwrap();
        format!("{} -> i64{}", &text[..result], &text[end..])
    });
    let rejected = db.snapshot(altered, &cancel).unwrap();
    assert_eq!(fingerprint, db.environment_fingerprint(&cancel).unwrap());
    assert!(rejected.modules().flat_map(|file| file.analyze(&Default::default()).unwrap().diagnostics()).any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "add" && reason.contains("member shapes"))));
    // Removing just the blanket leaves TryFrom and its concrete impls intact.

    let facts = snapshot
        .module(convert.id())
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let implementation = facts
        .lowered
        .module
        .headers
        .impls
        .iter()
        .find(|item| item.methods.iter().any(|method| method.name == "try_into"))
        .unwrap();
    let span = facts
        .lowered
        .module
        .item_site(Item::Impl(implementation.id))
        .full;
    let (missing, _) = edit_source(&sources, convert, |text| {
        let mut text = text.to_owned();
        text.replace_range(span.start..span.end, "");
        text
    });
    let rejected = db.snapshot(missing, &cancel).unwrap();
    assert!(
        rejected
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "try_into"))
    );

    // Canonical conversion recognition must reject additional trait or method obligations.
    let text = convert.text();
    let start = text.find("fn try_from(value: S)").unwrap();
    let method = &text[start..start + text[start..].find(';').unwrap()];
    let bounded_method = format!("{method} where Self: Marker");
    for (from, to) in [
        ("pub trait TryFrom<S> {", "pub trait TryFrom<S>: Marker {"),
        ("pub trait TryFrom<S> {", "pub trait TryFrom<S: Marker> {"),
        (method, bounded_method.as_str()),
    ] {
        let (constrained, replacement) = edit_source(&sources, convert, |text| {
            assert!(text.contains(from), "missing conversion witness {from}");
            format!("pub trait Marker {{}}\n{}", text.replace(from, to))
        });
        let rejected = db.snapshot(constrained, &cancel).unwrap();
        let diagnostics = rejected
            .module(replacement.id())
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics();
        assert!(diagnostics.iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { reason, .. } if reason == "invalid static conversion relationship")), "{from}: {diagnostics:?}");
        assert!(
            !diagnostics.iter().any(|diagnostic| matches!(
                diagnostic.kind,
                kagari_source::diagnostic::DiagnosticKind::UnknownTrait { .. }
            )),
            "{diagnostics:?}"
        );
        assert!(rejected.check_program(root, &Default::default()).is_err());
    }

    let (incomplete, _) = edit_source(&sources, &ops, |text| {
        text.replace("#[lang = \"add\"]", "#[demo::tag = \"add\"]")
    });
    let rejected = db.snapshot(incomplete, &cancel).unwrap();
    assert!(rejected.modules().flat_map(|file| file.analyze(&Default::default()).unwrap().diagnostics()).any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "add" && reason.contains("missing required"))));
    snapshot.check_program(root, &cancel).unwrap();
}
