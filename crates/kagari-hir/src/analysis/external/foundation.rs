//! Canonical bundled roles and forwarders, checked from their authored source.

use super::tests::assert_clean;
use crate::{
    analysis::{
        AnalysisDatabase, FileAnalysis,
        core_source::{change_core, packaged_modules},
    },
    compile_input::program::{AdmissionError, CheckedCompilation},
    resolver::resolved::ResolvedName,
    tests::with_standard_sources,
    types::TypeId,
};
use kagari_common::identity::DefinitionKind;
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_types::{
    language::{Protocol, binding, role::LangRole},
    scalar::BuiltinType,
};
use std::sync::Arc;

/// Check both forwarders against their authored trait member and generic obligation.
fn check_forwarding_declarations(file: &FileAnalysis) {
    let facts = file.result().facts();
    let definitions = file.definitions();
    let root = definitions.lookup_root(&Protocol::From.module()).unwrap();
    for (trait_name, method_name) in [("Into", "into"), ("TryInto", "try_into")] {
        let interface = definitions
            .lookup_child(root, DefinitionKind::Trait, trait_name, 0)
            .unwrap();
        let mut candidates = facts.aggregates.implementations().filter(|i| {
            i.trait_type.declaration == interface
                && definitions.resolve(i.id).unwrap().module() == &Protocol::From.module()
        });
        let signature = candidates.next().unwrap();
        assert!(candidates.next().is_none());
        let member = definitions
            .lookup_child(interface, DefinitionKind::Method, method_name, 0)
            .unwrap();
        let method = definitions
            .lookup_child(signature.id, DefinitionKind::Method, method_name, 0)
            .unwrap();
        assert_eq!(signature.methods[&member], method);
        let actual = facts
            .typed
            .signatures
            .functions()
            .iter()
            .find(|f| facts.declarations.definition(ResolvedName::Function(f.id)) == Some(&method))
            .unwrap();
        assert_eq!(actual.bounds, signature.bounds);
        assert_eq!(actual.bounds.values().map(Vec::len).sum::<usize>(), 1);
    }
}

#[test]
fn authored_foundation_roles_and_forwarders_control_application_and_admission() {
    let source = Arc::new(SourceFile::new(
        "foundation.kgr",
        include_str!("../../../tests/fixtures/analysis/external/foundation_client.kgr"),
    ));
    let root = source.id();
    let sources = with_standard_sources(SourceSnapshot::single_file(source));
    let mut db = AnalysisDatabase::default();
    let cancel = Default::default();
    let fingerprint = db.environment_fingerprint(&cancel).unwrap();
    let snapshot = db.snapshot(sources.clone(), &cancel).unwrap();
    assert_clean(&snapshot);
    let convert = packaged_modules()
        .iter()
        .find(|m| m.module_identity() == &Protocol::From.module())
        .unwrap();
    check_forwarding_declarations(snapshot.file(convert.id()).unwrap());
    let roles = snapshot
        .files()
        .map(|file| file.result().facts().declarations.language_items.len())
        .sum::<usize>();
    assert_eq!(roles, LangRole::ALL.len());
    let file = snapshot.file(root).unwrap();
    {
        let result = file
            .definitions()
            .lookup(&binding::result_declaration())
            .unwrap();
        let result = file
            .result()
            .facts()
            .aggregates
            .enumerations()
            .find(|item| item.id == result)
            .unwrap();
        assert_eq!(
            result
                .variants
                .iter()
                .map(|variant| (variant.name.as_str(), variant.reports_failure))
                .collect::<Vec<_>>(),
            [("Ok", false), ("Err", true)]
        );
    }
    let facts = file.result().facts();
    let iteration = facts
        .lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| facts.typed.type_table().iteration(id))
        .unwrap();
    assert_eq!(
        Some(iteration.into_interface.declaration),
        Protocol::Iterable.definition(file.definitions())
    );
    assert_eq!(
        Some(iteration.next_interface.declaration),
        Protocol::Iterator.definition(file.definitions())
    );
    let TypeId::Struct(iterator) = &iteration.iterator else {
        panic!(
            "map should use its authored adapter, got {:?}",
            iteration.iterator
        );
    };
    let definitions = file.definitions();
    let owner = definitions
        .lookup_root(&Protocol::Iterator.module())
        .unwrap();
    assert_eq!(
        Some(iterator.declaration),
        definitions.lookup_child(owner, DefinitionKind::Struct, "MapIterator", 0)
    );
    let item = TypeId::Builtin(BuiltinType::I32);
    assert_eq!(iterator.arguments, [item.clone(), item.clone()]);
    assert_eq!(iteration.item, item);

    let ops = packaged_modules()
        .iter()
        .find(|m| *m.module_identity() == Protocol::Add.module())
        .unwrap();
    let mut altered = ops.clone();
    change_core(&mut altered, |text| {
        let method = text.find("    fn add(self, rhs: Rhs)").unwrap();
        let result = method + text[method..].find(" -> ").unwrap();
        let end = result + text[result..].find(';').unwrap();
        format!("{} -> i64{}", &text[..result], &text[end..])
    });
    db.replace_core_fixture(altered);
    assert_ne!(
        fingerprint,
        db.environment_fingerprint(&Default::default()).unwrap()
    );
    let rejected = db.snapshot(sources.clone(), &Default::default()).unwrap();
    assert!(rejected.files().flat_map(|file| file.result().diagnostics()).any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "add" && reason.contains("member shapes"))));
    // Removing just the blanket leaves TryFrom and its concrete impls intact.
    db.replace_core_fixture(ops.clone());
    let mut missing = convert.clone();
    let facts = snapshot.file(convert.id()).unwrap().result().facts();
    let implementation = facts
        .lowered
        .module
        .impls
        .iter()
        .find(|item| item.methods.iter().any(|method| method.name == "try_into"))
        .unwrap();
    let span = implementation.origin.diagnostic_span();
    change_core(&mut missing, |text| {
        let mut text = text.to_owned();
        text.replace_range(span.start..span.end, "");
        text
    });
    db.replace_core_fixture(missing);
    let rejected = db.snapshot(sources.clone(), &Default::default()).unwrap();
    assert!(
        rejected
            .file(root)
            .unwrap()
            .result()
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
        let mut constrained = convert.clone();
        change_core(&mut constrained, |text| {
            assert!(text.contains(from), "missing conversion witness {from}");
            format!("pub trait Marker {{}}\n{}", text.replace(from, to))
        });
        let id = constrained.id();
        db.replace_core_fixture(constrained);
        let rejected = db.snapshot(sources.clone(), &Default::default()).unwrap();
        let diagnostics = rejected.file(id).unwrap().result().diagnostics();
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

    db.replace_core_fixture(convert.clone());
    let mut incomplete = ops.clone();
    change_core(&mut incomplete, |text| {
        text.replace("#[lang = \"add\"]", "#[meta = \"add\"]")
    });
    db.replace_core_fixture(incomplete);
    let rejected = db.snapshot(sources, &Default::default()).unwrap();
    assert!(rejected.files().flat_map(|file| file.result().diagnostics()).any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::InvalidLanguageRole { role, reason } if role == "add" && reason.contains("missing required"))));
    let cancel = Default::default();
    let program = snapshot.check_program(root, &cancel).unwrap();
    assert!(matches!(
        CheckedCompilation::from_program(&program, &cancel),
        Err(AdmissionError::MissingNativeEvidence(_))
    ));
}
