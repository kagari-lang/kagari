use super::*;
use crate::{
    analysis::eligibility::BodyEligibility,
    db::ProjectView,
    declarations::DeclarationId,
    tests::{authored_sources, with_foundation_sources, with_standard_sources},
};
use kagari_base::{identity::ModuleIdentity, span::Span};
use kagari_hir::imports::{ResolvedTarget, SourceDeclRef, SourceItem};
use kagari_source::{
    diagnostic::{DiagnosticKind, Severity},
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{language::Protocol, names::NameNamespace};

fn query(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn empty_snapshot_does_not_inject_foundation_sources() {
    let cancel = CancellationToken::default();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::default(), &cancel)
        .unwrap();
    assert_eq!(snapshot.modules().count(), 0);
    assert_eq!(snapshot.modules().count(), 0);
}

#[test]
fn core_alias_uses_only_the_supplied_projection() {
    let sources = authored_sources(
        &mut SourceDatabase::default(),
        [
            (
                "app",
                "main",
                "use core::api::Number; fn value(x: Number) -> Number { x }",
            ),
            ("other", "api", "pub struct Number {}"),
        ],
        &[("app", "core", "other")],
    );
    let client = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let cancel = CancellationToken::default();
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    snapshot.check_program(client, &cancel).unwrap();
    assert_eq!(snapshot.modules().count(), 2);
}

#[test]
fn declaration_query_stops_before_body_resolution_signatures_and_const_evaluation() {
    let mut sources = SourceDatabase::default();
    let text = "struct Point { var x: i32 } trait Show { fn show(self) -> i32; } fn bad<T: Absent>(value: Missing) -> Missing { unknown } const BAD: i32 = 1 / 0; fn good(value: i32) -> i32 { val local = value; local }";
    let id = sources
        .set("headers.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let declarations = query(&mut db, &sources);
    let file = declarations.module(id).unwrap();
    assert!(
        file.declaration_diagnostics().is_empty(),
        "{:?}",
        file.declaration_diagnostics()
    );
    for name in ["Point", "x", "Show", "show", "bad", "T", "BAD", "good"] {
        assert!(
            file.declarations().iter().any(|d| d.name == name),
            "missing {name}"
        );
    }
    assert!(
        file.declarations()
            .iter()
            .all(|d| !matches!(d.id, DeclarationId::Binding(_)))
    );
    assert!(
        file.names()
            .items
            .lookup("good", NameNamespace::Value)
            .is_some_and(|r| matches!(
                r.target(),
                Some(ResolvedTarget::Source(SourceDeclRef {
                    item: SourceItem::Function(_),
                    ..
                }))
            ))
    );
    let complete = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let full = complete.module(id).unwrap();
    assert!(
        !full
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(
        !full
            .signatures(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    for declaration in file.declarations().iter() {
        assert_eq!(complete.declaration(&declaration.id), Some(declaration));
    }
}

#[test]
fn derive_lists_recover_atomically_and_rebind_argument_sites() {
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    for trivia in ["", "/* edited */ "] {
        let text = format!(
            "trait Hash {{}} {trivia}#[derive(Debug, Hash, /* again */ Hash, Hash)] struct Duplicate {{}} \
             #[derive(Hash)] #[derive(Eq)] struct Twice {{}} \
             #[derive = [Eq]] #[derive(Debug)] struct Assigned {{}} \
             #[derive = [Eq] #[derive(Hash, Eq)] struct Unclosed {{}} \
             #[derive(Hash, , Debug)] struct Broken {{}} \
             #[derive(Hash, /* here */ Debug,)] enum Good {{ Unit }}"
        );
        let id = sources
            .set("derive.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let view = query(&mut db, &sources);
        let file = view.module(id).unwrap();
        let span = |name: &str| {
            let start = text.find(name).unwrap();
            Span::new(start, start + name.len())
        };
        let errors: Vec<_> = file
            .declaration_diagnostics()
            .iter()
            .filter(|d| matches!(d.kind, DiagnosticKind::InvalidDerive { .. }))
            .collect();
        assert_eq!(errors.len(), 7, "{errors:?}");
        let first = span("Hash, /* again */").start;
        let duplicate = span("Hash, Hash)] struct Duplicate").start;
        assert_eq!(errors[0].span, Some(Span::new(duplicate, duplicate + 4)));
        assert_eq!(errors[0].related(), Some(Span::new(first, first + 4)));
        assert_eq!(errors[1].span, Some(span("#[derive(Eq)]")));
        assert_eq!(errors[1].related(), Some(span("#[derive(Hash)]")));
        assert_eq!(errors[2].span, Some(span("#[derive = [Eq]]")));
        assert_eq!(errors[3].related(), errors[2].span);
        assert_eq!(errors[3].span, Some(span("#[derive(Debug)]")));
        assert_eq!(
            errors[4].span.unwrap().start,
            span("#[derive = [Eq] #").start
        );
        assert_eq!(errors[5].related(), errors[4].span);
        assert_eq!(errors[5].span, Some(span("#[derive(Hash, Eq)]")));
        let missing = errors[6].span.unwrap();
        assert_eq!(missing.start, missing.end);
        assert_eq!(missing.start, span(", Debug)] struct Broken").start);
        let requests = &file.entry.header.attributes.as_ref().unwrap().derives;
        let owner = SourceItem::Enum(file.lowered().module.headers.enums[0].id);
        let selected: Vec<_> = requests
            .iter()
            .map(|r| (r.owner, r.protocol, &text[r.site.start..r.site.end]))
            .collect();
        assert_eq!(
            selected,
            [
                (owner, Protocol::Debug, "Debug"),
                (owner, Protocol::Hash, "Hash")
            ]
        );
    }
}

#[test]
fn derive_rejects_invalid_targets_and_arguments_at_the_written_site() {
    for (text, expected) in [
        ("#[derive(Hash)] fn f() {}", "#[derive(Hash)]"),
        ("#[derive(Hash)] type X = i32;", "#[derive(Hash)]"),
        ("#[derive()] struct S {}", "#[derive()]"),
        ("#[derive] struct S {}", "#[derive]"),
        ("#[derive(Debug, fmt::Hash)] struct S {}", "fmt::Hash"),
        ("#[derive(Display)] struct S {}", "Display"),
        ("#[derive(true)] struct S {}", "true"),
        ("#[derive(name = Eq)] struct S {}", "name = Eq"),
        ("#[derive([Hash])] struct S {}", "[Hash]"),
        ("struct S { #[derive(Hash)] val n: i32 }", "#[derive(Hash)]"),
    ] {
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("derive.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let view = query(&mut SemanticDb::default(), &sources);
        let file = view.module(id).unwrap();
        let [error] = file.declaration_diagnostics() else {
            panic!("{text}: {:?}", file.declaration_diagnostics());
        };
        assert!(
            matches!(error.kind, DiagnosticKind::InvalidDerive { .. }),
            "{text}: {error:?}"
        );
        let site = error.span.unwrap();
        assert_eq!(&text[site.start..site.end], expected);
        assert!(
            file.entry
                .header
                .attributes
                .as_ref()
                .unwrap()
                .derives
                .is_empty()
        );
    }
}

#[test]
fn declaration_attribute_errors_are_shared_header_diagnostics() {
    for (text, selected, attribute, kind) in [
        (
            include_str!(
                "../../../tests/fixtures/ui/local_functions/local_unsupported_reflect.kgr"
            ),
            "outer",
            "#[reflect]",
            DiagnosticKind::UnsupportedAttribute {
                name: "reflect".into(),
            },
        ),
        (
            include_str!("../../../tests/fixtures/analysis/unknown_declaration_attribute.kgr"),
            "healthy",
            "#[unknown(reason = \"test\")]",
            DiagnosticKind::UnknownAttribute {
                name: "unknown".into(),
            },
        ),
    ] {
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("attributes.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let mut db = SemanticDb::default();
        let declarations = query(&mut db, &sources);
        let file = declarations.module(id).unwrap();
        let header = file.declaration_diagnostics();
        let [error] = header else {
            panic!("expected one declaration error for {attribute}, got {header:?}");
        };
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.kind, kind);
        let span = error.span.expect("authored attribute range");
        assert_eq!(&text[span.start..span.end], attribute);

        let signatures = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        assert_eq!(
            signatures
                .module(id)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap(),
            header
        );
        let declaration = file
            .declarations()
            .iter()
            .find(|d| d.name == selected)
            .unwrap();
        let DeclarationId::Definition(owner) = &declaration.id else {
            panic!("function definition")
        };
        let body_project = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let body = body_project
            .module_by_identity((owner).module())
            .expect("selected module")
            .body(owner, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            body_project
                .module(id)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap(),
            header
        );
        assert!(body.diagnostics().is_empty(), "{:?}", body.diagnostics());
        assert_eq!(body.eligibility(), BodyEligibility::Unavailable);

        let full = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let analysis = full.module(id).unwrap();
        assert_eq!(
            analysis.analyze(&Default::default()).unwrap().diagnostics(),
            header
        );
        assert!(!analysis.declarations_eligible(&Default::default()).unwrap());
        let function = analysis
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|f| f.name == selected)
            .unwrap();
        assert_eq!(
            analysis
                .body_eligibility(function.id, &Default::default())
                .unwrap(),
            BodyEligibility::Unavailable
        );
    }
}

#[test]
fn declarations_follow_import_visibility_edits_and_keep_old_locations() {
    let mut sources = SourceDatabase::default();
    let mut insert = |name: &str, text: &str| {
        let path = format!("mem://{name}");
        sources
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        sources.set(&path, text.into(), SourceLayer::Base).unwrap()
    };
    let dependency = insert("dep", "pub struct Data { val value: i32 }");
    let root = insert("root", "use pkg::dep::Data; fn pass(x: Data) -> Data { x }");
    let mut db = SemanticDb::default();
    let first = query(&mut db, &sources);
    assert!(
        first
            .module(root)
            .unwrap()
            .declaration_diagnostics()
            .is_empty()
    );
    let old = first
        .module(dependency)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "Data")
        .unwrap()
        .clone();
    sources
        .set(
            "mem://dep",
            "// 中文😀\r\nstruct Data { val value: i32 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let second = query(&mut db, &sources);
    assert_eq!(
        first.module(root).unwrap().source().revision(),
        second.module(root).unwrap().source().revision()
    );
    assert!(
        second
            .module(root)
            .unwrap()
            .declaration_diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ImportNotPublic { .. }))
    );
    assert_eq!(first.declaration(&old.id), Some(&old));
    assert_ne!(
        second
            .declaration(&old.id)
            .unwrap()
            .source_location()
            .unwrap(),
        old.source_location().unwrap()
    );
    let fresh = query(&mut SemanticDb::default(), &sources);
    assert_eq!(
        second.module(root).unwrap().declaration_diagnostics(),
        fresh.module(root).unwrap().declaration_diagnostics()
    );
    sources.close_overlay("mem://dep").unwrap();
    let restored = query(&mut db, &sources);
    assert!(
        restored
            .module(root)
            .unwrap()
            .declaration_diagnostics()
            .is_empty()
    );
}

#[test]
fn declaration_queries_keep_recovery_across_out_of_order_requests() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "recovery.kgr",
            "fn old() -> i32 { 1 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let old_source = sources.snapshot();
    let old = query(&mut db, &sources);
    sources
        .set(
            "recovery.kgr",
            "fn good() -> i32 { 42 } fn bad() { val x = ; }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let latest = query(&mut db, &sources);
    let names = latest.module(id).unwrap().names();
    assert!(
        names
            .items
            .lookup("good", NameNamespace::Value)
            .is_some_and(|r| matches!(
                r.target(),
                Some(ResolvedTarget::Source(SourceDeclRef {
                    item: SourceItem::Function(_),
                    ..
                }))
            ))
    );
    assert!(
        !latest
            .module(id)
            .unwrap()
            .declaration_diagnostics()
            .is_empty()
    );
    assert!(old.module(id).unwrap().declaration_diagnostics().is_empty());
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        db.snapshot(old_source.clone(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    let stale = db.snapshot(old_source, &Default::default()).unwrap();
    let names = stale.module(id).unwrap().names();
    assert!(
        names
            .items
            .lookup("old", NameNamespace::Value)
            .is_some_and(|r| matches!(
                r.target(),
                Some(ResolvedTarget::Source(SourceDeclRef {
                    item: SourceItem::Function(_),
                    ..
                }))
            ))
    );
    let again = query(&mut db, &sources);
    assert_eq!(
        latest.module(id).unwrap().declaration_diagnostics(),
        again.module(id).unwrap().declaration_diagnostics()
    );
    assert_eq!(
        stale.module(id).unwrap().source().text(),
        old.module(id).unwrap().source().text()
    );
    assert_eq!(
        latest.module(id).unwrap().source().text(),
        again.module(id).unwrap().source().text()
    );
    assert_eq!(latest.revision(), sources.snapshot().revision());
}

#[test]
fn changing_parser_budget_only_affects_new_requests() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "budget.kgr",
            "fn good() -> i32 { 42 } @ @ fn later() -> i32 { 7 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let old = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let has_later = |snapshot: &ProjectView| {
        snapshot
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .iter()
            .any(|d| d.name == "later")
    };
    assert!(has_later(&old));
    let mut fork = db.clone();
    fork.set_parse_limits(kagari_syntax::parser::ParseLimits {
        max_diagnostics: 0,
        ..Default::default()
    });
    let limited = fork
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(!has_later(&limited));
    assert!(has_later(&old));
    assert!(limited.check_program(id, &Default::default()).is_err());
    assert!(
        limited
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(
                d.kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "parser diagnostics",
                    limit: 0
                }
            ))
    );
    let unchanged = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(has_later(&unchanged));
    fork.set_parse_limits(Default::default());
    let restored = fork
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(has_later(&restored));
    assert!(!has_later(&limited));
    assert!(
        restored
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .all(|d| !matches!(d.kind, DiagnosticKind::CompileLimitExceeded { .. }))
    );
}

#[test]
fn bare_string_needs_the_selected_prelude_but_qualified_string_does_not() {
    let mut sources = SourceDatabase::default();
    sources
        .set(
            "main.kgr",
            "fn bare(x: String) { }\nfn qualified(x: alloc::string::String) { }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = SemanticDb::default();
    let root = sources.snapshot().files().next().unwrap().id();
    let foundation = with_foundation_sources(sources.snapshot());
    let source_files = foundation.files().count();
    let analyzed = database.snapshot(foundation, &Default::default()).unwrap();
    let diagnostics = analyzed
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(
        matches!(
            diagnostics,
            [diagnostic] if matches!(
                &diagnostic.kind,
                DiagnosticKind::UnknownType { type_name, function_name, .. }
                    if type_name == "String" && function_name == "bare"
            )
        ),
        "{diagnostics:?}"
    );
    let installed = database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    assert!(
        installed
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(analyzed.modules().count(), source_files);
}
