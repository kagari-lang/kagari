use super::{FactKind, SourceBodyKind, SourceBudget, SourceEvidence, collect};
use crate::tests::common::program_ok;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_sema::{CheckedAnalysis, analysis::AnalysisDatabase};
use kagari_source::source_database::{SourceDatabase, SourceLayer};

fn evidence(module: &CheckedAnalysis) -> SourceEvidence {
    collect(
        module,
        &mut SourceBudget::new(&CancellationToken::default()),
    )
    .unwrap()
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
    let mut database = AnalysisDatabase::default();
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
    let mut database = AnalysisDatabase::default();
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
