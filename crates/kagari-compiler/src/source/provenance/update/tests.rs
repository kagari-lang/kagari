use super::{FactKind, SourceBody, SourceBodyKind, SourceEvidence, collect, library};
use crate::{
    source::provenance::{collect_authored_sources, collect_body_sources},
    tests::common::{compilation, program_ok},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_sema::{CheckedAnalysis, db::SemanticDb};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{language::Protocol, ty::TyKind};

fn evidence(module: &CheckedAnalysis) -> SourceEvidence {
    collect(module, &CancellationToken::default()).unwrap()
}

#[test]
fn initializer_retains_parentheses_and_literal_trivia() {
    let publication = include_str!("../../../../tests/fixtures/updates/publication.kgr");
    let program = program_ok(&format!(
        "{publication}\nstatic val S: String = (r#\" // keep /* this */ \"#);"
    ));
    let module = program.root();
    let item = module
        .lowered
        .module
        .headers
        .statics
        .iter()
        .find(|item| item.name == "N")
        .unwrap();
    let span = module
        .lowered
        .module
        .static_initializer_span(item.id)
        .unwrap();
    assert_eq!(
        &module.lowered.source.text()[span.start..span.end],
        "((1 + 2))"
    );
    let hir = &module.lowered.module;
    let root_span = hir.expr_span(hir.static_initializer(item.id));
    assert_eq!(
        &module.lowered.source.text()[root_span.start..root_span.end],
        "1 + 2"
    );
    let records = evidence(module);
    let statics = records
        .bodies
        .iter()
        .filter(|body| body.kind == SourceBodyKind::StaticInitializer)
        .collect::<Vec<_>>();
    assert_eq!(records.initializers.len(), 2);
    let [first, second] = statics.as_slice() else {
        panic!("expected two static bodies");
    };
    let range = first.initializer.unwrap();
    assert_eq!(range.start, 0);
    assert_eq!(range.end, first.tokens.len());
    assert_eq!(
        first
            .tokens
            .iter()
            .map(|token| token.text.as_str())
            .collect::<Vec<_>>(),
        ["(", "(", "1", "+", "2", ")", ")"]
    );
    assert!(
        second
            .tokens
            .iter()
            .any(|token| token.text == "r#\" // keep /* this */ \"#")
    );
    for body in &records.bodies {
        for fact in &body.facts {
            assert!(fact.site.start <= fact.site.end && fact.site.end <= body.tokens.len());
        }
    }
}

#[test]
fn static_evidence_ignores_trivia_and_callee_contents_but_not_its_expression() {
    let source = include_str!("../../../../tests/fixtures/updates/initializer-evidence.kgr");
    let mut sources = SourceDatabase::default();
    let mut database = SemanticDb::default();
    let mut revision = |text: &str| {
        let root = sources
            .set("update.kgr", text.into(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = database
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let program = snapshot.check_program(root, &Default::default()).unwrap();
        evidence(program.root())
    };
    // Revisions share their database's definition identities. Source evidence is
    // compared in that retained scope, just as it is during source preparation.
    let left = revision(source);
    let trivia = revision(&source.replace("helper() + C", "helper() /* comment */ + C"));
    let changed_callees = revision(
        &source
            .replace("C + 1", "C + 2")
            .replace("    1\n", "    3\n"),
    );
    let changed_expression = revision(&source.replace("helper() + C", "helper() + 2"));
    assert_eq!(left, trivia);
    assert_eq!(left, changed_callees);
    assert_ne!(left, changed_expression);
    for body in left.bodies {
        if body.kind == SourceBodyKind::StaticInitializer {
            let aliases = body
                .facts
                .iter()
                .filter(|fact| {
                    fact.kind == FactKind::Type
                        && fact.targets.iter().any(|id| id.name() == Some("Number"))
                })
                .collect::<Vec<_>>();
            let [annotation] = aliases.as_slice() else {
                panic!("expected only the initializer's type annotation");
            };
            assert_eq!(annotation.site.end, annotation.site.start + 1);
            assert_eq!(body.tokens[annotation.site.start].text, "Number");
        } else {
            assert!(body.tokens.is_empty());
            assert!(body.facts.is_empty());
            assert!(body.initializer.is_none());
        }
    }
}

#[test]
fn identical_initializer_tokens_retain_direct_import_identity() {
    let provider =
        include_str!("../../../../tests/fixtures/updates/initializer-import-provider.kgr");
    let source = include_str!("../../../../tests/fixtures/updates/initializer-import-user.kgr");
    let mut sources = SourceDatabase::default();
    for name in ["left", "right", "app"] {
        sources
            .bind_module(
                &format!("{name}.kgr"),
                ModuleIdentity::new("pkg", [name]).unwrap(),
            )
            .unwrap();
    }
    for name in ["left", "right"] {
        sources
            .set(&format!("{name}.kgr"), provider.into(), SourceLayer::Base)
            .unwrap();
    }
    let root = sources
        .set("app.kgr", source.into(), SourceLayer::Base)
        .unwrap();
    let mut database = SemanticDb::default();
    let before = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    sources
        .set(
            "app.kgr",
            source.replace("pkg::left", "pkg::right"),
            SourceLayer::Base,
        )
        .unwrap();
    let after = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    let before_records = evidence(before.root());
    let after_records = evidence(after.root());
    assert_eq!(
        before_records.bodies[0].tokens,
        after_records.bodies[0].tokens
    );
    for (records, path) in [(&before_records, "left"), (&after_records, "right")] {
        for (name, kind) in [
            ("target", FactKind::Call),
            ("VALUE", FactKind::Reference),
            ("CELL", FactKind::Reference),
        ] {
            assert!(records.bodies[0].facts.iter().any(|fact| fact.kind == kind
                && fact.targets.iter().any(|target| {
                    target.name().unwrap() == name && target.module().path_eq(&[path])
                })));
        }
    }
}

#[test]
fn tokenless_derived_methods_keep_template_dependencies_and_physical_request_sites() {
    let source = include_str!("../../../../tests/fixtures/derive/provenance.kgr");
    let program = program_ok(source);
    let input = compilation(&program);
    let cancel = CancellationToken::default();
    let (templates, ordinary) = library::collect(program.root(), &cancel).unwrap();
    let ([key], [message]) = (templates.bodies.as_slice(), ordinary.bodies.as_slice()) else {
        panic!("generic Key and concrete Message each supply one method");
    };
    let members = |body: &SourceBody| {
        body.facts
            .iter()
            .filter(|fact| fact.kind == FactKind::Member)
            .flat_map(|fact| &fact.targets)
            .map(|id| id.name().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(members(key), ["value"]);
    assert_eq!(members(message), ["Empty", "Item"]);
    let field = key
        .facts
        .iter()
        .find(|fact| fact.kind == FactKind::Member)
        .unwrap();
    let TyKind::Parameter(parameter) = field.types[0].kind() else {
        panic!("value must retain the implementation binder");
    };
    assert_eq!(parameter.owner.authored(), key.declaration.parent());
    assert!(message.facts.iter().flat_map(|fact| &fact.types).any(
        |ty| matches!(ty.kind(), TyKind::Struct(item) if item.declaration.name() == Some("Key"))
    ));

    let all = collect_authored_sources(&input, |owner| owner == input.root(), &cancel).unwrap();
    let selected = collect_body_sources(
        &input,
        [&key.declaration, &message.declaration].into_iter(),
        &cancel,
    )
    .unwrap();
    for body in [key, message] {
        assert!(body.tokens.is_empty());
        assert!(body.facts.iter().any(|fact| fact.kind == FactKind::Protocol
            && fact.targets[0].parent() == Some(&Protocol::PartialEq.definition())));
        let owner = body.declaration.parent().unwrap();
        let anchor = all
            .declarations
            .iter()
            .find(|anchor| &anchor.declaration == owner)
            .unwrap();
        let method = selected
            .declarations
            .iter()
            .find(|record| record.declaration == body.declaration)
            .unwrap();
        assert_eq!(method.kind, Some(SourceBodyKind::Function));
        assert_eq!(method.range.start, anchor.range.start);
        assert_eq!(&source[anchor.range.start..anchor.range.end], "PartialEq");
        let extent = &source[method.range.start..method.range.end];
        assert!(extent.ends_with('}'));
        assert!(extent.contains(if body.declaration == key.declaration {
            "val value: T"
        } else {
            "Item(Key<i32>)"
        }));
        assert!(
            all.declarations
                .iter()
                .any(|d| d.declaration == body.declaration && d.range == method.range)
        );
    }
}
