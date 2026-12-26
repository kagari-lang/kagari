use super::{CompletionSite, NameRole, PathOwner, SiteKind, ValueUse};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::{module::ModuleSyntax, visit::NodeRef},
    parser::{ParseOptions, parse},
    token::TokenKind,
};

const SITES: &str = include_str!("../../../../tests/fixtures/lsp/completion-sites.kgr");

#[test]
fn typed_sites_keep_import_groups_field_keys_and_value_positions_distinct() {
    let syntax = parsed(SITES);
    let site = at(&syntax, "nested::{qu");
    assert_path(&site.kind, &["crate", "nested"], NameRole::Import);
    assert_eq!(site.prefix, "qu");
    assert_eq!(
        &SITES[site.replacement.start..site.replacement.end],
        "query"
    );
    assert_ne!(site.following, Some(TokenKind::LParen));

    let site = at(&syntax, "val count: i32 = crate::nested::qu");
    assert_path(&site.kind, &["crate", "nested"], NameRole::Expression);
    assert_eq!(site.following, Some(TokenKind::LParen));
    assert!(
        site.enclosing
            .iter()
            .any(|node| matches!(node, NodeRef::BindingStmt(_)))
    );
    assert!(matches!(
        at(&syntax, "(point: Po").kind,
        SiteKind::Names(NameRole::Type)
    ));
    assert!(matches!(
        at(&syntax, "where T: Ch").kind,
        SiteKind::Names(NameRole::Bound)
    ));

    assert!(matches!(
        at(&syntax, "Point { x: count, y").kind,
        SiteKind::StructField(NodeRef::StructExpr(_))
    ));
    assert!(matches!(
        at(&syntax, "Point { x: cou").kind,
        SiteKind::Names(NameRole::Expression)
    ));
    assert!(matches!(
        at(&syntax, "val Point { x: first, y").kind,
        SiteKind::StructField(NodeRef::Pattern(_))
    ));
    assert!(matches!(
        at(&syntax, "val Point { x: fir").kind,
        SiteKind::Names(NameRole::Pattern)
    ));
    assert!(matches!(
        at(&syntax, "impl Check for Point {").kind,
        SiteKind::ImplMember(_)
    ));
    assert!(matches!(
        at(&syntax, "#[tool::al").kind,
        SiteKind::Attribute { segments } if segments == ["tool"]
    ));
    let lint = at(&syntax, "allow(\"unused_pa");
    assert!(matches!(lint.kind, SiteKind::Attribute { segments }
        if segments == ["tool", "allow"]));
    assert_eq!(lint.prefix, "unused_pa");
    assert_eq!(
        &SITES[lint.replacement.start..lint.replacement.end],
        "\"unused_parameter\""
    );
    assert!(
        matches!(at(&syntax, "point.").kind, SiteKind::Member(anchor)
        if anchor == SITES.find("point.x").unwrap() + "point.".len())
    );

    for marker in ["// field", "\"rep"] {
        let offset = SITES.find(marker).unwrap() + marker.len();
        assert!(
            CompletionSite::at(&syntax, offset, &Default::default())
                .unwrap()
                .is_none()
        );
    }
    assert!(matches!(
        at(&syntax, "\"report {fi").kind,
        SiteKind::Names(NameRole::Interpolation)
    ));
}

#[test]
fn missing_roles_recover_without_substituting_an_unrelated_scope() {
    for (before, edited, anchor, namespace) in [
        (
            "val count: i32 =",
            "val count:  =",
            "val count: ",
            NameRole::Type,
        ),
        (
            "fn tally() -> i32",
            "fn tally() -> ",
            "fn tally() -> ",
            NameRole::Type,
        ),
        ("where T: Check", "where T: ", "where T: ", NameRole::Bound),
        (
            "= crate::nested::query()",
            "= ",
            "val count: i32 = ",
            NameRole::Expression,
        ),
    ] {
        let text = SITES.replacen(before, edited, 1);
        let syntax = parsed(&text);
        let site = at(&syntax, anchor);
        assert!(
            matches!(site.kind, SiteKind::Names(role) if role == namespace),
            "{anchor}"
        );
        let cursor = text.find(anchor).unwrap() + anchor.len();
        assert_eq!(site.replacement, Span::new(cursor, cursor), "{anchor}");
    }

    let syntax = parsed(&SITES.replacen("crate::nested::query()", "crate::nested::", 1));
    let site = at(&syntax, "val count: i32 = crate::nested::");
    assert_path(&site.kind, &["crate", "nested"], NameRole::Expression);

    let syntax = parsed(&SITES.replacen("point: Point", "point: crate::Point", 1));
    assert_path(
        &at(&syntax, "(point: crate::Po").kind,
        &["crate"],
        NameRole::Type,
    );

    let syntax = parsed(SITES.split_once("    val message").unwrap().0);
    let offset = syntax.source().text().len();
    assert!(matches!(
        CompletionSite::at(&syntax, offset, &Default::default())
            .unwrap()
            .unwrap()
            .kind,
        SiteKind::Names(NameRole::Statement)
    ));

    let syntax = parsed(&SITES.replacen("nested::{query}", "nested::{ }", 1));
    assert_path(
        &at(&syntax, "nested::{ ").kind,
        &["crate", "nested"],
        NameRole::Import,
    );

    let syntax = parsed(&SITES.replacen("#[tool::allow(\"unused_parameter\")]", "#[tool::]", 1));
    assert!(
        matches!(at(&syntax, "#[tool::").kind, SiteKind::Attribute { segments }
        if segments == ["tool"])
    );

    let syntax = parsed(SITES);
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(CompletionSite::at(&syntax, 0, &cancel).is_err());
}

#[test]
fn applied_and_qualified_paths_retain_their_typed_receiver_after_the_angle() {
    for (before, edited, anchor, qualifier, namespace) in [
        (
            "crate::nested::query()",
            "crate::Point<i32>::",
            "= crate::Point<i32>::",
            &["crate", "Point"][..],
            NameRole::Expression,
        ),
        (
            "crate::nested::query()",
            "<Point as Check>::",
            "= <Point as Check>::",
            &["Check"][..],
            NameRole::Expression,
        ),
        (
            "val count: i32 =",
            "val count: <Point as Check>:: =",
            "val count: <Point as Check>::",
            &["Check"][..],
            NameRole::Type,
        ),
    ] {
        let syntax = parsed(&SITES.replacen(before, edited, 1));
        let site = at(&syntax, anchor);
        assert_path(&site.kind, qualifier, namespace);
        match site.kind {
            SiteKind::Path {
                owner: Some(PathOwner::Qualified(qualified)),
                ..
            } if qualifier == ["Check"] => {
                assert!(qualified.receiver().is_some() && qualified.member().is_none());
            }
            SiteKind::Path {
                owner: Some(PathOwner::Applied(span)),
                ..
            } if qualifier == ["crate", "Point"] => {
                assert_eq!(
                    &syntax.source().text()[span.start..span.end],
                    "crate::Point<i32>"
                );
            }
            _ => panic!("expected typed path owner at {anchor}"),
        }
    }
}

#[test]
fn insertion_keeps_the_right_word_unconsumed() {
    let syntax = parsed("fn f() { inc(1) }");
    let site = at(&syntax, "fn f() { ");
    assert_eq!(site.prefix, "");
    assert_eq!(site.replacement, Span::new(9, 9));
    assert_eq!(site.following, Some(TokenKind::Ident));

    let syntax = parsed("#[derive(Debug)] struct S {}");
    let site = at(&syntax, "#[derive(");
    assert!(matches!(site.kind, SiteKind::Attribute { .. }));
    assert_eq!(site.replacement, Span::new(9, 14));
}

#[test]
fn member_gaps_respect_grouped_calls_and_assignment_targets() {
    for (text, usage) in [
        ("fn f() { (x.\n    work)(); }", ValueUse::Callee),
        ("fn f() { x. value = 1; }", ValueUse::Place),
        ("fn f() { consume(x. work()); }", ValueUse::Callee),
        ("fn f() { x. /* gap */ work(); }", ValueUse::Operand),
        ("fn f() { x.\n    visit(42).is_some(); }", ValueUse::Operand),
        ("fn f() { x.visit(42).is_some(); }", ValueUse::Callee),
        ("fn f() { x.\n    m.get(1).is_some(); }", ValueUse::Operand),
        ("fn f() { x.m.get(1).is_some(); }", ValueUse::Qualifier),
        ("fn f() { (x. visit(42)).is_some(); }", ValueUse::Callee),
        ("fn f() { consume(x. visit(42)).done(); }", ValueUse::Callee),
    ] {
        let syntax = parsed(text);
        assert_eq!(at(&syntax, "x.").value_use(), usage, "{text}");
    }
}

#[test]
fn path_gaps_distinguish_following_calls_from_continuations() {
    for (text, usage) in [
        ("val m = api::\n    m.insert(1, 2);", ValueUse::Operand),
        ("val m = api::\n    m.get(1).is_some();", ValueUse::Operand),
        ("api:: /* gap */ read()[0].finish();", ValueUse::Operand),
        ("api::m.get(1).is_some();", ValueUse::Qualifier),
        ("api::read().finish();", ValueUse::Callee),
        ("api:: m.get(1).is_some(;", ValueUse::Qualifier),
        ("api:: n::get(1).is_some();", ValueUse::Qualifier),
        ("(api:: m.get(1)).is_some();", ValueUse::Qualifier),
        ("consume(api:: m.get(1)).done();", ValueUse::Qualifier),
        ("table[api:: m.get(1)].done();", ValueUse::Qualifier),
        ("api:: /* gap */ work();", ValueUse::Operand),
        ("api::n::work();", ValueUse::Qualifier),
        ("api::\n    n /* keep */ ::work();", ValueUse::Qualifier),
        ("api::work();", ValueUse::Callee),
        ("api:: /* keep */ (42);", ValueUse::Callee),
        ("consume(api:: m.insert(1, 2));", ValueUse::Qualifier),
        ("(api::\n    work)();", ValueUse::Callee),
        ("api:: name = 1;", ValueUse::Place),
    ] {
        let syntax = parsed(&format!("fn f() {{ {text} }}"));
        assert_eq!(at(&syntax, "api::").value_use(), usage, "{text}");
    }
}

fn parsed(text: &str) -> ModuleSyntax {
    let source = SourceFile::new("completion-sites.kgr", text);
    parse(&source, ParseOptions::default(), &Default::default())
        .unwrap()
        .module()
}

fn at<'a>(syntax: &'a ModuleSyntax, before: &str) -> CompletionSite<'a> {
    let source = syntax.source().text();
    let offset = source.find(before).expect("cursor anchor") + before.len();
    CompletionSite::at(syntax, offset, &Default::default())
        .unwrap()
        .unwrap_or_else(|| panic!("no completion at {before:?}"))
}

fn assert_path(kind: &SiteKind<'_>, prefix: &[&str], expected_role: NameRole) {
    let SiteKind::Path { segments, role, .. } = kind else {
        panic!("expected path beginning with {prefix:?}");
    };
    assert_eq!(segments, prefix);
    assert_eq!(*role, expected_role);
}
