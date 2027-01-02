use super::{
    CompletionKind, Insertion, SemanticDb, SourceDatabase, analyze, analyze_with, fixture_module,
    project_packages, set_fixture, with_standard_sources,
};
use crate::{
    AnalyzerQueries,
    file::SelectedBody,
    ide::completion::{
        CompletionList, CompletionRelevance, InsertionStyle, agreement,
        postfix::{MAX_MATCH_ARMS, Operation, PostfixPlan},
    },
};
use kagari_source::source_database::SourceLayer;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::convert::identity;

#[test]
fn if_requires_the_whole_checked_condition_and_its_own_boundary() {
    for (draft, operand) in [
        ("ready.¦;", Some("ready")),
        ("ready.i¦", Some("ready")),
        ("ready.¦", Some("ready")),
        ("ready.if¦; // keep\n pred(2);", Some("ready")),
        ("val value = ready; value.if¦;", Some("value")),
        ("check(42).if¦;", Some("check(42)")),
        ("ready.if¦", Some("ready")),
        ("pred(1).if¦; pred(2);", Some("pred(1)")),
        ("(!ready).if¦;", Some("(!ready)")),
        ("(1 == 2).if¦;", Some("(1 == 2)")),
        ("if ready { ready.if¦ }", Some("ready")),
        ("!ready.if¦;", None),
        ("ready && ready.if¦;", None),
        ("ready.if¦x;", None),
        ("if ready {} else ready.if¦;", None),
        ("val x = ready.if¦;", None),
        ("pred(false).if¦;", None),
        ("pred(1, 2).if¦;", None),
        ("pred(1).if¦\npred(2);", Some("pred(1)")),
        ("ready.i¦\npred(2);", Some("ready")),
        ("ready.if¦\r\nval t = pred(2);", Some("ready")),
        ("ready.if¦\nif ready {}", Some("ready")),
        ("ready.if¦ pred(2);", None),
        ("ready.if¦\npred(false);", None),
        ("ready.if¦\npred(;", None),
        ("pred(false).if¦\npred(2);", None),
        ("!ready.if¦\npred(2);", None),
        ("ready.¦\n    pred(2);", None),
        ("ready.i¦\n    .next();", None),
        ("pred(\n1).if¦;", None),
        ("ready /*keep*/.if¦;", None),
        ("ready. if¦;", None),
        ("ready.if¦()", None),
    ] {
        let text = format!(
            "fn pred(n: i32) -> bool {{ true }} fn f(ready: bool, check: fn(i32) -> bool) {{ {draft} }}"
        );
        let menu = complete(&text);
        let plan = menu.candidates.iter().find_map(|item| match &item.choice {
            Insertion::Postfix(plan) if item.label == "if" => Some(plan),
            _ => None,
        });
        assert_eq!(
            plan.map(|p| &text[p.operand.range.start..p.operand.range.end]),
            operand,
            "{draft}"
        );
        if let Some(plan) = plan {
            assert_eq!(plan.deletion().end, menu.replacement.start);
            assert_eq!(plan.suffix, menu.replacement);
        }
    }
}

#[test]
fn if_preserves_the_written_operand_instead_of_the_decoded_string() {
    let operand = r#"probe(r"😀$0}\n")"#;
    let text = format!("fn probe(s: String) -> bool {{ true }} fn f() {{ {operand}.if; }}");
    let (file, view) = analyze_with(&text, with_standard_sources);
    let menu = view
        .queries()
        .completion(
            file,
            text.find(".if").unwrap() + 3,
            None,
            Default::default(),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    let plan = menu
        .candidates
        .iter()
        .find_map(|item| match &item.choice {
            Insertion::Postfix(plan) if item.label == "if" => Some(plan),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        &text[plan.operand.range.start..plan.operand.range.end],
        operand
    );
}

#[test]
fn if_needs_a_proven_unit_tail_and_a_physical_closing_brace() {
    for marked in [
        "fn f(ready: bool) -> bool { ready.if¦ }",
        "fn f(ready: bool) -> bool { ready.i¦ }",
        "fn f(ready: bool) { ready.if¦",
        "fn f(ready: bool) { ready.if¦;",
        "fn f(ready: bool) { val result = { ready.if¦ }; }",
        "fn f(ready: bool) { val result = || { ready.if¦ }; }",
    ] {
        assert!(
            !complete(marked)
                .candidates
                .iter()
                .any(|item| matches!(item.choice, Insertion::Postfix(_))),
            "{marked}"
        );
    }
}

#[test]
fn if_compares_inner_call_targets_across_independent_lowerings() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let app = "use dep::source; fn f(check: fn(i32) -> bool) { check(source()).if; }";
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), app);
    for package in ["left", "right"] {
        set_fixture(
            &mut sources,
            package,
            fixture_module(package, &[]),
            include_str!("../../../../tests/fixtures/lsp/postfix-ide-source.kgr"),
        );
    }
    let [left, same, right] = ["left", "left", "right"].map(|package| {
        SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &cancel,
            )
            .unwrap()
    });
    let offered = |views: &[_], style, postfix| {
        agreement::complete(
            views,
            file,
            app.find(".if").unwrap() + 3,
            None,
            style,
            postfix,
            &cancel,
        )
        .unwrap()
        .unwrap()
        .candidates
        .iter()
        .any(|group| matches!(group[0].choice, Insertion::Postfix(_)))
    };
    assert!(offered(&[&left, &same], InsertionStyle::Templates, true));
    assert!(offered(&[&right], InsertionStyle::Arguments, true));
    assert!(!offered(&[&left, &right], InsertionStyle::Templates, true));
    assert!(!offered(&[&left, &same], InsertionStyle::Plain, true));
    assert!(!offered(&[&left, &same], InsertionStyle::Templates, false));
}

fn rewrite<'a>(menu: &'a CompletionList, label: &str) -> Option<&'a PostfixPlan> {
    menu.candidates.iter().find_map(|item| match &item.choice {
        Insertion::Postfix(plan) if item.label == label => Some(plan.as_ref()),
        _ => None,
    })
}

#[test]
fn not_negates_only_whole_checked_boolean_statements() {
    for draft in ["x.¦;", "x.n¦;", "x.no¦", "x.not¦;", "(!x).not¦"] {
        let menu = complete(&format!("fn f(x:bool) {{ {draft} }}"));
        let plan = rewrite(&menu, "not").unwrap_or_else(|| panic!("{draft}"));
        assert_eq!(plan.operation, Operation::Not);
        assert_eq!(plan.needs_semicolon(), !draft.ends_with(';'));
    }
    for draft in [
        "n.not¦;",
        "!x.not¦;",
        "x.no¦t;",
        "x && x.not¦;",
        "val y = !x.not¦;",
        "val y = x && x.not¦;",
        "val y: i32 = x.not¦;",
        "val y = x /*keep*/.not¦;",
    ] {
        assert!(
            rewrite(
                &complete(&format!("fn f(x:bool,n:i32) {{ {draft} }}")),
                "not"
            )
            .is_none(),
            "{draft}"
        );
    }
}

#[test]
fn not_rewrites_whole_values_without_a_statement_terminator() {
    for draft in [
        "fn f(x:bool) { if x.¦ {} }",
        "fn f(x:bool) { val y = x.¦; }",
        "fn f(x:bool, p:fn(bool)) { p(x.¦); }",
        "fn f(x:bool, p:fn(bool,bool)) { p(x.¦, true); }",
        "fn f(x:bool)->bool { return x.¦; }",
        "fn f(x:bool)->bool { x.¦ }",
    ] {
        for prefix in ["", "n", "no", "not"] {
            let text = draft.replace('¦', &format!("{prefix}¦"));
            let menu = complete(&text);
            let not = rewrite(&menu, "not").unwrap_or_else(|| panic!("{text}"));
            assert!(!not.needs_semicolon(), "{text}");
            for label in ["if", "val", "var", "for", "match"] {
                assert!(rewrite(&menu, label).is_none(), "{text}: {label}");
            }
            assert_eq!(
                rewrite(&menu, "return").is_some(),
                prefix.is_empty() && draft.ends_with("{ x.¦ }"),
                "{text}"
            );
        }
    }
    for text in [
        "fn f(x:bool)->i32 { x.not¦ }",
        "fn f(x:bool)->i32 { return x.not¦; }",
        "fn f(x:bool,p:fn(i32)) { p(x.not¦); }",
        "fn f(test:fn(i32)->bool) { if test(false).not¦ {} }",
    ] {
        assert!(rewrite(&complete(text), "not").is_none(), "{text}");
    }
}

#[test]
fn bindings_use_an_independent_value_and_avoid_capture() {
    for draft in [
        "x.¦;",
        "x.v¦;",
        "x.va¦",
        "x.val¦;",
        "(x + x).val¦",
        "x.var¦;",
        "x.var¦",
    ] {
        let menu = complete(&format!("fn f(x:i32) {{ {draft} }}"));
        for (label, op) in [
            ("val", Operation::Val("extracted".into())),
            ("var", Operation::Var("extracted".into())),
        ] {
            let plan = rewrite(&menu, label);
            if label.starts_with(draft.split_once('.').unwrap().1.split_once('¦').unwrap().0) {
                let plan = plan.unwrap_or_else(|| panic!("{draft} {label}"));
                assert_eq!(plan.operation, op);
                assert_eq!(plan.needs_semicolon(), !draft.ends_with(';'));
            } else {
                assert!(plan.is_none());
            }
        }
    }
    let menu = complete("fn f<extracted>(extracted1:i32) { extracted1.val¦; val extracted2 = 1; }");
    assert_eq!(
        rewrite(&menu, "val").unwrap().operation,
        Operation::Val("extracted3".into())
    );
    let menu = complete("mod m { pub struct extracted; } use self::m::*; fn f(x:i32) { x.var¦; }");
    assert_eq!(
        rewrite(&menu, "var").unwrap().operation,
        Operation::Var("extracted1".into())
    );
    for draft in [
        "x + x.val¦;",
        "x.va¦l;",
        "x.val¦ x;",
        "missing.val¦;",
        "bad(false).val¦;",
        "val y = x.var¦;",
        "[].val¦;",
    ] {
        let menu = complete(&format!(
            "fn bad(n:i32)->i32 {{ n }} fn f(x:i32) {{ {draft} }}"
        ));
        assert!(
            rewrite(&menu, "val").is_none() && rewrite(&menu, "var").is_none(),
            "{draft}"
        );
    }
}

#[test]
fn inserted_statements_terminate_before_the_next_sibling_or_tail() {
    for (operand, keyword) in [("x", "val"), ("x", "var"), ("flag", "not")] {
        for next in ["x;", "visit();", "visit()"] {
            let text = format!(
                "fn visit() {{}} fn f(x:i32, flag:bool) {{ {operand}.{keyword}¦\n{next} }}"
            );
            let menu = complete(&text);
            assert!(
                rewrite(&menu, keyword).is_some_and(PostfixPlan::needs_semicolon),
                "{text}"
            );
        }
    }
}

#[test]
fn only_direct_final_synchronous_results_can_be_returned() {
    for draft in ["x.¦;", "x.¦", "x.r¦;", "x.ret¦", "x.return¦;", "x.return¦"] {
        let menu = complete(&format!("fn f(x:bool)->bool {{ {draft} }}"));
        let plan = rewrite(&menu, "return").unwrap_or_else(|| panic!("{draft}"));
        assert_eq!(plan.operation, Operation::Return);
        assert_eq!(plan.needs_semicolon(), !draft.ends_with(';'));
        assert!(rewrite(&menu, "val").is_none());
        assert!(rewrite(&menu, "if").is_none());
    }
    assert!(
        rewrite(
            &complete("struct S {} impl S { fn f(self,x:i32)->i32 { x.return¦; } }"),
            "return"
        )
        .is_some()
    );
    for marked in [
        "fn f(x:i32)->bool { x.return¦; }",
        "fn f(x:i32)->i32 { x.return¦; x }",
        "fn f(x:i32)->i32 { x.return¦\nx }",
        "fn f(x:i32)->i32 { x.ret¦\nx }",
        "fn f(x:i32)->i32 { x.ret¦; return x; }",
        "fn f(x:i32)->i32 { if true { x.return¦; } x }",
        "fn f(x:i32)->i32 { if true { x.ret¦ } else { x } }",
        "fn f(x:i32)->i32 { val thunk = || { x.return¦; }; x }",
        "async fn f(x:i32)->i32 { x.return¦; }",
        "fn f(x:i32)->i32 { x.ret¦urn; }",
        "fn f(x:i32)->i32 { x.return¦;",
    ] {
        assert!(rewrite(&complete(marked), "return").is_none(), "{marked}");
    }
}

const ITERATION: &str = include_str!("../../../../tests/fixtures/lsp/postfix-ide-iteration.kgr");

#[test]
fn for_requires_two_closed_dispatches_on_the_written_operand() {
    let cases = [
        ("v.¦;", Some("v")),
        ("v.f¦", Some("v")),
        ("v.fo¦;", Some("v")),
        ("v.for¦;", Some("v")),
        ("Vec::[1, 2].for¦;", Some("Vec::[1, 2]")),
        ("Vec<i32>::[n; 2].for¦;", Some("Vec<i32>::[n; 2]")),
        ("Vec<i32>::[false].for¦;", None),
        ("v.iter().for¦", Some("v.iter()")),
        ("rows.for¦;", Some("rows")),
        ("(0i32..4).for¦;", Some("(0i32..4)")),
        ("(0i32..=n).fo¦;", Some("(0i32..=n)")),
        ("cursor.for¦;", None),
        ("open.for¦;", None),
        ("boxed.for¦;", None),
        ("('a'..'z').for¦;", None),
        ("(0i32..).for¦;", None),
        ("(..4i32).for¦;", None),
        ("(..).for¦;", None),
        ("0..n.for¦;", None),
        ("v.iter().for¦_each;", None),
        ("v.for¦\nv.len();", Some("v")),
        ("v.fo¦\nv.len();", Some("v")),
        ("v.¦\n    len();", None),
    ];
    let (head, probe) = ITERATION.split_once("fn probe").unwrap();
    let mut text = head.to_owned();
    let mut sites = Vec::new();
    for (i, (draft, operand)) in cases.into_iter().enumerate() {
        let function = format!("fn probe{i}{}", probe.replace("v.len();", draft));
        sites.push((text.len() + function.find('¦').unwrap(), draft, operand));
        text.push_str(&function.replace('¦', ""));
    }
    let (file, view) = analyze_with(&text, with_standard_sources);
    let mut expanded = text.clone();
    let mut loops = 0;
    for (cursor, draft, operand) in sites.into_iter().rev() {
        let menu = view
            .queries()
            .completion(file, cursor, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap();
        let plan = rewrite(&menu, "for");
        assert_eq!(
            plan.as_ref()
                .map(|p| &text[p.operand.range.start..p.operand.range.end]),
            operand,
            "{draft}"
        );
        if let Some(plan) = plan {
            assert!(matches!(plan.operation, Operation::For(_)));
            let source = &text[plan.operand.range.start..plan.operand.range.end];
            expanded.replace_range(
                plan.suffix.start..plan.suffix.end,
                &format!("for _ in {source} {{}}"),
            );
            expanded.replace_range(plan.deletion().start..plan.deletion().end, "");
            loops += 1;
        } else {
            let start = cursor - draft.find('¦').unwrap();
            expanded.replace_range(start..start + draft.replace('¦', "").len(), "");
        }
        if draft.starts_with("v.iter()") {
            assert!(
                menu.candidates.iter().any(|i| i.label == "for_each"),
                "{draft}"
            );
        }
    }

    let (file, view) = analyze_with(&expanded, with_standard_sources);
    let cancel = &Default::default();
    let diagnostics = view.diagnostics(file, cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let module = view.module(file).unwrap();
    assert_eq!(expanded.matches("for _ in").count(), loops);
    for (offset, _) in expanded.match_indices("for _ in") {
        let selected = SelectedBody::at(module, offset, cancel).unwrap().unwrap();
        let query = selected.queries(cancel);
        let facts = query.facts();
        let table = facts.typed.type_table();
        let (expr, resolved) = facts
            .lowered
            .module
            .nodes
            .body_expression_sites(query.body_owner().unwrap())
            .find_map(|(id, _)| Some((id, table.iteration(id)?)))
            .unwrap();
        let proof = facts
            .aggregates
            .scope(cancel)
            .unwrap()
            .closed_iteration(&table.expr_type(expr).unwrap(), cancel)
            .unwrap();
        assert_eq!(&proof.resolved, resolved);
        assert_eq!(resolved.item, Ty::builtin(BuiltinType::I32));
    }
}

#[test]
fn different_iteration_providers_remove_only_for() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let app = "mod model; use self::model::Rows; fn f(rows:Rows) { rows.; }";
    let file = set_fixture(&mut sources, "mem://app", fixture_module("app", &[]), app);
    // Change only the iterator provider, not the physical declaration of Rows.
    let (model, _) = ITERATION.split_once("fn probe").unwrap();
    let (cursor, rows) = model.split_once("pub struct Rows").unwrap();
    set_fixture(
        &mut sources,
        "mem://model",
        fixture_module("app", &["model"]),
        &format!("pub mod cursor; use self::cursor::Cursor; pub struct Rows{rows}"),
    );
    set_fixture(
        &mut sources,
        "mem://cursor",
        fixture_module("app", &["model", "cursor"]),
        cursor,
    );
    let snapshot = |sources: &SourceDatabase| {
        SemanticDb::default()
            .snapshot(with_standard_sources(sources.snapshot()), &cancel)
            .unwrap()
    };
    let left = snapshot(&sources);
    let same = snapshot(&sources);
    sources
        .set(
            "mem://cursor",
            cursor.replace("None", "Some(1)"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let right = snapshot(&sources);
    let offered = |owners: &[_]| {
        let menu = agreement::complete(
            owners,
            file,
            app.find("rows.").unwrap() + 5,
            None,
            InsertionStyle::Templates,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let has = |label| {
            menu.candidates.iter().any(|group| {
                group[0].label == label && matches!(group[0].choice, Insertion::Postfix(_))
            })
        };
        assert!(has("val") && has("var"));
        has("for")
    };
    assert!(offered(&[&left, &same]));
    assert!(offered(&[&right]));
    assert!(!offered(&[&left, &right]));
}

fn match_arms(menu: &CompletionList) -> Option<&[String]> {
    let plan = rewrite(menu, "match").expect("expected a match rewrite");
    assert!(!plan.needs_semicolon());
    let Operation::Match(plan) = &plan.operation else {
        panic!("unexpected operation")
    };
    plan.arms()
}

#[test]
fn match_uses_checked_alias_payloads_and_todo_at_the_operand() {
    let declarations = include_str!("../../../../tests/fixtures/lsp/actions-missing.kgr")
        .split_once("fn read")
        .unwrap()
        .0;
    for (draft, call) in [
        ("x.¦;", "todo()"),
        ("x.m¦", "todo()"),
        ("x.mat¦;", "todo()"),
        ("x.match¦;", "todo()"),
        ("x.match¦ /* keep */;", "todo()"),
        ("x.match¦\nx;", "todo()"),
        ("val todo = 1; send(1, true).match¦;", "core::panic::todo()"),
    ] {
        let text = format!("{declarations}fn run(x: Signal<i32>) {{ {draft} }}");
        let cursor = text.find('¦').unwrap();
        let text = text.replace('¦', "");
        let (file, view) = analyze_with(&text, with_standard_sources);
        let menu = view
            .queries()
            .completion(file, cursor, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap();
        let arms = match_arms(&menu).unwrap();
        assert_eq!(
            arms,
            ["Idle", "Pair(..)", "Hit { .. }", "Done"]
                .map(|name| format!("Signal::{name} => {call}")),
            "{draft}"
        );
        let plan = rewrite(&menu, "match").unwrap();
        let operand = &text[plan.operand.range.start..plan.operand.range.end];
        let mut expanded = text.clone();
        expanded.replace_range(
            plan.suffix.start..plan.suffix.end,
            &format!("match {operand} {{ {} }}", arms.join(", ")),
        );
        expanded.replace_range(plan.deletion().start..plan.deletion().end, "");
        let (file, view) = analyze_with(&expanded, with_standard_sources);
        let diagnostics = view.diagnostics(file, &Default::default()).unwrap();
        assert!(diagnostics.is_empty(), "{expanded}\n{diagnostics:?}");
    }
}

#[test]
fn match_rejects_open_types_unsafe_paths_and_consumed_braces() {
    for marked in [
        "enum E<T> { A(T) } fn f<T>(x:E<T>) { x.ma¦; }",
        "fn f(x:i32) { x.match¦; }",
        "enum E { A } fn f(x:E) { x.match¦ }",
        "enum E { A } fn f(x:E) { if true { x.match¦ } }",
        "enum E { A } fn f(x:E) { x.match¦;",
        "enum E { A } fn f(x:E) { x.ma¦tch; }",
        "enum E { A } fn f(x:E) { val core = 1; x.match¦; }",
        "enum E { A } fn f(x:E) { x.match¦\nx;",
        "enum E { A } fn f(x:E)->E { x.ma¦ }",
    ] {
        assert!(rewrite(&complete(marked), "match").is_none(), "{marked}");
    }
    let hidden = include_str!("../../../../tests/fixtures/lsp/match-arms-hidden.kgr")
        .replace("match input {}", "input.ma¦");
    assert!(rewrite(&complete(&hidden), "match").is_none());
    let visible = complete(&hidden.replace("mod detail", "pub mod detail"));
    assert_eq!(
        match_arms(&visible).unwrap(),
        ["crate::api::detail::Event::Idle => core::panic::todo()"]
    );
}

#[test]
fn match_budget_is_all_or_empty_and_does_not_require_a_call_for_the_skeleton() {
    let budget = MAX_MATCH_ARMS;
    for count in [budget, budget + 1, 512] {
        let variants = (0..count).map(|i| format!("V{i}")).collect::<Vec<_>>();
        let prefix = if count == 512 { "val core = 1;" } else { "" };
        let menu = complete(&format!(
            "enum E {{ {} }} fn f(x:E) {{ {prefix} x.match¦; }}",
            variants.join(", ")
        ));
        let arms = match_arms(&menu);
        if count > budget {
            assert!(arms.is_none());
        } else {
            let expected = variants
                .iter()
                .map(|name| format!("E::{name} => core::panic::todo()"))
                .collect::<Vec<_>>();
            assert_eq!(arms.unwrap(), expected);
        }
    }
}

#[test]
fn identical_match_text_requires_the_same_path_provider() {
    let mut sources = SourceDatabase::default();
    let app = "mod model; mod route; use self::route::Alias; fn f(x:Alias) { x.; }";
    let file = set_fixture(&mut sources, "mem://app", fixture_module("app", &[]), app);
    set_fixture(
        &mut sources,
        "mem://model",
        fixture_module("app", &["model"]),
        "pub enum Kind { A }",
    );
    let route = "pub type Alias = crate::model::Kind;";
    set_fixture(
        &mut sources,
        "mem://route",
        fixture_module("app", &["route"]),
        route,
    );
    let cancel = Default::default();
    let snapshot = |sources: &SourceDatabase| {
        SemanticDb::default()
            .snapshot(with_standard_sources(sources.snapshot()), &cancel)
            .unwrap()
    };
    let left = snapshot(&sources);
    let same = snapshot(&sources);
    sources
        .set("mem://route", format!("\n{route}"), SourceLayer::Overlay)
        .unwrap();
    let right = snapshot(&sources);
    let offered = |owners: &[_]| {
        let menu = agreement::complete(
            owners,
            file,
            app.find("x.").unwrap() + 2,
            None,
            InsertionStyle::Templates,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        assert!(menu.candidates.iter().any(|g| g[0].label == "val"));
        menu.candidates.iter().find_map(|g| match &g[0].choice {
            Insertion::Postfix(p) if let Operation::Match(plan) = &p.operation => {
                plan.arms().map(<[_]>::to_vec)
            }
            _ => None,
        })
    };
    let arms = offered(&[&left, &same]).unwrap();
    assert_eq!(arms, ["Alias::A => todo()"]);
    assert_eq!(offered(&[&right]).unwrap(), arms);
    assert!(offered(&[&left, &right]).is_none());
}

fn complete(marked: &str) -> CompletionList {
    let cursor = marked.find('¦').unwrap();
    let (file, view) = analyze(&marked.replace('¦', ""));
    view.queries()
        .completion(file, cursor, None, Default::default(), &Default::default())
        .unwrap()
        .unwrap()
}

#[test]
fn calls_preserve_existing_syntax_and_function_values_through_grouping() {
    for (source, label, allow) in [
        (
            "fn f(cb:fn()) { var action = cb; ac¦ = cb; }",
            "action",
            false,
        ),
        ("fn f(cb:fn()) { (c¦)(); }", "cb", false),
        (
            "fn id<T>(a:T) -> T { a } fn f() { i¦::<i32>(1); }",
            "id",
            false,
        ),
        (
            "struct S {} impl S { fn take<T>(self,x:T) {} } fn f(s:S) { s.ta¦::<i32>(1); }",
            "take",
            false,
        ),
        (
            "fn f(cb:fn()) -> fn() { if true { c¦ } else { cb } }",
            "cb",
            false,
        ),
        (
            "fn f(cb:fn()) -> fn() { match true { _ => c¦ } }",
            "cb",
            false,
        ),
        ("fn work()->i32 { 1 } const C:i32 = wo¦;", "work", false),
        ("fn f(cb:fn()) -> (fn(),bool) { (c¦,true) }", "cb", false),
        ("fn f(cb:fn()) -> [fn()] { [c¦; 2] }", "cb", false),
        (
            "mod n { pub fn work() {} } fn f() -> (fn(),i32) { (n::¦,1) }",
            "work",
            false,
        ),
        (
            "fn f(cb:fn()) -> fn() -> fn() { || { return c¦; } }",
            "cb",
            false,
        ),
        ("fn f(cb:fn()) { val g = || c¦; }", "cb", true),
        ("fn f(cb:fn()->bool) { if (c¦) {} }", "cb", true),
    ] {
        let list = complete(source);
        assert!(
            list.candidates.iter().any(|item| item.label == label
                && item.detail.as_deref().is_some_and(|s| s.starts_with("fn"))),
            "{source}"
        );
        assert_eq!(
            list.candidates
                .iter()
                .any(|item| item.label == label && matches!(item.choice, Insertion::Invoke(_))),
            allow,
            "{source}"
        );
    }
}

#[test]
fn await_uses_the_completed_type_and_replaces_only_the_member() {
    let marked = "type Pending = core::task::Task<bool>; async fn f(x:Pending) -> bool { x.aw¦x }";
    let list = complete(marked);
    let item = list
        .candidates
        .iter()
        .find(|item| item.label == "await")
        .unwrap();
    assert_eq!(item.kind, CompletionKind::Keyword);
    assert_eq!(item.ty, Some(Ty::builtin(BuiltinType::Bool)));
    assert_eq!(item.detail.as_deref(), Some("bool"));
    assert_eq!(item.relevance, CompletionRelevance::Expected);
    let mut accepted = marked.replace('¦', "");
    accepted.replace_range(
        list.replacement.start..list.replacement.end,
        item.insertion.as_ref().unwrap_or(&item.label),
    );
    assert_eq!(accepted, marked.replace("aw¦x", "await"));

    let list = complete("async fn fetch() -> i32 { 1 } async fn f() -> i32 { fetch().¦");
    assert_eq!(list.replacement.start, list.replacement.end);
    let item = list
        .candidates
        .iter()
        .find(|item| item.label == "await")
        .unwrap();
    assert_eq!(item.ty, Some(Ty::builtin(BuiltinType::I32)));
}

#[test]
fn await_obeys_the_nearest_callable_and_member_role() {
    for (source, offer) in [
        (
            "fn f(x:core::task::Task<i32>) { val g = async || x.¦; }",
            true,
        ),
        (
            "fn f(x:core::task::Task<i32>) { val p = async { x.¦ }; }",
            true,
        ),
        (
            "async fn f(x:core::task::Task<i32>) { val g = || x.¦; }",
            false,
        ),
        (
            "async fn f() { fn inner(x:core::task::Task<i32>) { x.¦; } }",
            false,
        ),
        (
            "struct S {} impl S { async fn f(self, x:core::task::Task<i32>) { x.¦; } }",
            true,
        ),
        (
            "trait S { async fn f(self, x:core::task::Task<i32>) { x.¦; } }",
            false,
        ),
        ("async fn f(x:core::task::Task<i32>) { x.aw¦(); }", false),
        (
            "async fn f(x:core::task::Task<i32>) { x.¦cancel(); }",
            false,
        ),
        ("async fn f(x:core::task::Task<fn()>) { x.aw¦(); }", true),
    ] {
        let list = complete(source);
        let has = |label| list.candidates.iter().any(|item| item.label == label);
        assert!(has("cancel"), "{source}");
        assert_eq!(has("await"), offer, "{source}");
    }
    let place = complete("async fn f(x:core::task::Task<i32>) { (x.aw¦) = 1; }");
    assert!(
        place
            .candidates
            .iter()
            .all(|item| !matches!(item.label.as_str(), "await" | "cancel"))
    );
}

#[test]
fn a_lookalike_receiver_is_not_awaitable_without_the_core_interface() {
    let source = "struct Future<T> { val value:T } async fn f(x:Future<bool>) { x.; }";
    let (file, view) = analyze_with(source, identity);
    let cursor = source.find("x.").unwrap() + 2;
    let list = view
        .queries()
        .completion(file, cursor, None, Default::default(), &Default::default())
        .unwrap()
        .unwrap();
    assert!(list.candidates.iter().any(|item| item.label == "value"));
    assert!(!list.candidates.iter().any(|item| item.label == "await"));
}
