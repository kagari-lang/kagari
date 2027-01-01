//! Short editing fragments. Each caret is removed before parsing or analysis.

use super::{CompletionKind, analyze};
use crate::{AnalyzerQueries, ide::completion::CompletionList};

fn complete(marked: &str) -> Option<CompletionList> {
    let offset = marked.find('¦').unwrap();
    let text = marked.replacen('¦', "", 1);
    let (file, view) = analyze(&text);
    view.queries()
        .completion(file, offset, None, Default::default(), &Default::default())
        .unwrap()
}

#[test]
fn declarations_offer_only_valid_starts_and_modifier_tails() {
    for (source, expected) in [
        ("struct S { ¦ }", &["pub", "val", "var"][..]),
        ("struct S { pub(crate) v¦", &["val", "var"]),
        ("struct S { var na¦: i32 }", &[]),
        ("value struct S { ¦ }", &["pub", "val"]),
        ("value struct S { val n: i32, v¦ }", &["pub", "val"]),
        ("value struct S { pub v¦ }", &["val"]),
        ("value struct S { pub(crate) ¦", &["val"]),
        ("fn foo(¦) {}", &[]),
        ("trait A { fn get(s¦", &["self"]),
        ("impl S { fn get(self, ¦) {} }", &[]),
        ("impl S { fn get(¦", &["self"]),
        ("fn f() { val g = |p¦: i32| p; }", &[]),
        ("fn f<¦>() {}", &[]),
        ("pub fn ne¦", &[]),
        ("enum E { Name { ¦ } }", &[]),
        (
            "pub(super) native ¦",
            &["async", "async fn", "fn", "struct"],
        ),
        ("pub async f¦", &["fn"]),
        ("value ¦", &["struct"]),
        ("static ¦", &["val", "var"]),
        ("mod m { static ¦ }", &["val", "var"]),
        ("fn f<T>() { static v¦ }", &["val", "var"]),
        ("fn f() { val g = || { static ¦ }; }", &[]),
        ("fn f() { val g = async { static ¦ }; }", &[]),
        (
            "fn f() { val g = || { fn inner() { static ¦ } }; }",
            &["val", "var"],
        ),
        ("static val S: i32 = { static ¦ };", &[]),
        ("struct S { static ¦ }", &[]),
        ("mod m { struct S { val n:i32, static v¦ } }", &[]),
        ("struct S { async ¦ }", &[]),
        ("impl S { static ¦ }", &[]),
        ("trait T { static ¦ }", &[]),
        ("const C: i32 = { async f¦ };", &[]),
        ("const C: i32 = if true {} else ¦;", &[]),
        ("pub(¦)", &["crate", "super"]),
        ("trait A { ¦ }", &["const", "fn", "type"]),
        ("trait T { async ¦ }", &[]),
        ("trait T { native ¦ }", &[]),
        ("trait T { fn f() { async f¦ } }", &["fn"]),
        ("trait A { pub ¦", &[]),
        ("fn f() { while true { break ¦ } }", &[]),
        (
            "impl A { ¦",
            &["async", "async fn", "const", "fn", "native", "pub"],
        ),
        (
            "impl A { pub ¦",
            &["async", "async fn", "const", "fn", "native"],
        ),
        ("impl Read f¦", &["for", "where"]),
        ("impl Read for Set ¦", &["where"]),
        ("fn f<T>() -> T wh¦", &["where"]),
        ("fn f(callback: fn() ¦)", &[]),
        ("fn f(callback: fn()) ¦", &["where"]),
        ("fn f() { for (a,b) i¦", &["in"]),
        ("fn f() { if yes {} else ¦", &["if", "if else", "if val"]),
        ("fn f() { val Some(x) = next() el¦", &["as", "else"]),
        ("fn f() { match x { Some(y) ¦", &["if"]),
        ("fn f() { match x { Some(Some(y) ¦", &[]),
        (
            "fn f() { match x { Some(y) ¦ /* keep */ if ready => y } }",
            &[],
        ),
        ("use crate::thing ¦", &["as"]),
        ("use crate::thing as ¦", &[]),
    ] {
        let Some(list) = complete(source) else {
            assert!(expected.is_empty(), "missing {source}");
            continue;
        };
        assert!(
            !list.deferred_matches && list.imports.is_empty(),
            "{source}"
        );
        for item in &list.candidates {
            if matches!(item.label.as_str(), "async fn" | "if else" | "if val") {
                assert_eq!(item.kind, CompletionKind::Snippet, "{source}");
                assert!(item.choice.template().is_some(), "{source}");
            } else {
                assert_eq!(item.kind, CompletionKind::Keyword, "{source}");
            }
        }
        let labels: Vec<_> = list
            .candidates
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(labels, expected, "{source}");
    }
}

#[test]
fn templates_preserve_existing_declarations_delimiters_and_continuations() {
    for (source, label, expected) in [
        ("pub async f¦", "fn", Some("fn $1($2) {\n    $0\n}")),
        (
            "st¦ struct Other {}",
            "struct",
            Some("struct $1 {\n    $0\n}"),
        ),
        (
            "en¦ pub enum State {}",
            "enum",
            Some("enum $1 {\n    $0\n}"),
        ),
        ("tr¦ trait Next {}", "trait", Some("trait $1 {\n    $0\n}")),
        (
            "im¦ impl Read for S {}",
            "impl",
            Some("impl $1 {\n    $0\n}"),
        ),
        (
            "fn f() { val x = ma¦; }",
            "match",
            Some("match $1 {\n    $2 => {\n        $0\n    },\n}"),
        ),
        ("fn f() { i¦ check() {} }", "if", None),
        ("fn f() { ma¦ check() { _ => 1 } }", "match", None),
        ("fn f() { wh¦ val Some(x) = next() {} }", "while", None),
        ("fn f() { v¦ name: i32 = 1; }", "var", None),
        ("native async f¦;", "fn", Some("fn $1($2)")),
        ("trait T { ¦ }", "fn", Some("fn $1($2);$0")),
        ("impl S { native ¦ }", "fn", Some("fn $1($2);$0")),
        (
            "impl T { ¦ }",
            "async fn",
            Some("async fn $1($2) {\n    $0\n}"),
        ),
        (
            "trait T { fn f() { ¦ } }",
            "async fn",
            Some("async fn $1($2) {\n    $0\n}"),
        ),
        (
            "static val S: i32 = { f¦ };",
            "fn",
            Some("fn $1($2) {\n    $0\n}"),
        ),
        ("value struct S { pub v¦ }", "val", Some("val $1: $2$0")),
        (
            "struct S { ¦val other: bool }",
            "var",
            Some("var $1: $2,$0"),
        ),
        (
            "struct S { pub v¦, val id: i32 }",
            "var",
            Some("var $1: $2$0"),
        ),
        ("static ¦", "val", Some("val $1: $2 = $3;$0")),
        ("fn f() { if v¦ {} }", "val", Some("val $1 = $2$0")),
        ("fn f() { va¦; }", "val", Some("val $1 = $2")),
        (
            "fn f() { val¦; }",
            "val else",
            Some("val $1 = $2 else {\n    $0\n}"),
        ),
        (
            "fn f() { va¦ work(); }",
            "val else",
            Some("val $1 = $2 else {\n    $0\n};"),
        ),
        ("fn f() { if true {} va¦ }", "var", Some("var $1 = $2;$0")),
        ("fn f() { match x { Some(y) ¦", "if", None),
        ("impl Read f¦", "for", None),
        ("impl Read fo¦ Set {}", "for", None),
        ("fn f() { i¦ (ready) {} }", "if", None),
        ("fn f() { v¦ name = 1; }", "val", None),
        (
            "fn f() { va¦\nval other = 2; }",
            "val",
            Some("val $1 = $2;$0"),
        ),
        (
            "fn f() { var¦ val other = 2; }",
            "var",
            Some("var $1 = $2;$0"),
        ),
        ("fn f() { va¦\nname = 1; }", "var", None),
        ("fn f() { val¦ Some(x) = next(); }", "val", None),
        (
            "struct S { v¦ /*keep*/ val id: i32 }",
            "var",
            Some("var $1: $2,$0"),
        ),
        (
            "struct S { val¦ pub var id: i32 }",
            "val",
            Some("val $1: $2,$0"),
        ),
        ("struct S { v¦ items: i32 }", "val", None),
        ("fn¦ fn next() {}", "fn", Some("fn $1($2) {\n    $0\n}")),
        ("fn¦ pub fn next() {}", "fn", Some("fn $1($2) {\n    $0\n}")),
        ("fn f() { f¦ next(x: i32) {} }", "fn", None),
        ("trait T { f¦ fn next(); }", "fn", Some("fn $1($2);$0")),
        (
            "impl S { fn¦ fn next() {} }",
            "fn",
            Some("fn $1($2) {\n    $0\n}"),
        ),
        ("f¦\nnext<T>(x: T) {}", "fn", None),
        (
            "fn f() { fo¦ work(); }",
            "for",
            Some("for $1 in $2 {\n    $0\n}"),
        ),
        (
            "fn f() { for¦ work(); }",
            "for",
            Some("for $1 in $2 {\n    $0\n}"),
        ),
        (
            "fn f() { fo¦\nwork(\ninner({ many(); 1 })\n); }",
            "for",
            Some("for $1 in $2 {\n    $0\n}"),
        ),
        ("fn f() { fo¦ work(inner(); }", "for", None),
        ("fn f() { for¦ work(inner(); }", "for", None),
        ("fn f() { for¦ Pair(a, b) in pairs {} }", "for", None),
        (
            "fn f() { for¦ work(inner()); }",
            "for",
            Some("for $1 in $2 {\n    $0\n}"),
        ),
        (
            "fn f() { wh¦ return; }",
            "while",
            Some("while $1 {\n    $0\n}"),
        ),
        (
            "fn f() { i¦ val result = test({ work(); true }); }",
            "if",
            Some("if $1 {\n    $0\n}"),
        ),
        (
            "fn f() { i¦ match flag { _ => false } work(); }",
            "if else",
            Some("if $1 {\n    $2\n} else {\n    $0\n}"),
        ),
        (
            "fn f() { i¦ val ok = !test(Flag {}); }",
            "if",
            Some("if $1 {\n    $0\n}"),
        ),
        ("fn f() { fo¦ x in xs {} }", "for", None),
        ("fn f() { for¦ (a,b) in xs {} }", "for", None),
        ("fn f() { i¦\nval Some(x) = next() {} }", "if", None),
        ("fn f() { i¦\nval Some(x) = incoming {}; }", "if", None),
        ("fn f() { if¦\nval Some(x) = next() {} }", "if", None),
        ("fn f() { wh¦ test(\n{ run(); true }\n) {} }", "while", None),
        ("async fn f() { i¦\nasync { true }.await {} }", "if", None),
        ("async fn f() { if¦ async { true }.await {} }", "if", None),
        ("fn f() { match x { Some(y) i¦ ready => y } }", "if", None),
        ("fn f() { if¦ work(); }", "if", Some("if $1 {\n    $0\n}")),
        (
            "fn f() { ma¦ val n = 1; }",
            "match",
            Some("match $1 {\n    $2 => {\n        $0\n    },\n}"),
        ),
    ] {
        let list = complete(source).unwrap_or_else(|| panic!("missing completion at {source}"));
        let mut items = list.candidates.iter().filter(|item| item.label == label);
        let item = items
            .next()
            .unwrap_or_else(|| panic!("missing {label} at {source}"));
        assert_eq!(item.choice.template(), expected, "{source}");
        assert!(items.next().is_none(), "duplicate {label} at {source}");
    }
}

#[test]
fn conditional_heads_keep_the_existing_operand_and_body() {
    for (source, label) in [
        (
            "fn work() {} fn f(flag: bool) { i¦\n match flag { _ => false }\n { work(); } }",
            "if",
        ),
        (
            "fn f(flag: bool) { wh¦ match flag { _ => false } /*body*/ { work(); } }",
            "while",
        ),
        ("fn f(flag: bool) { i¦\nval true = flag { work(); } }", "if"),
        (
            "fn f(flag: bool) { wh¦\nval true = flag { work(); } }",
            "while",
        ),
        ("fn f(flag: bool) { if¦ val true = flag { work(); } }", "if"),
        ("fn f(flag: bool) { i¦ val true = flag {} }", "if"),
        ("fn f(flag:bool) { i¦\n val true = !flag {}; }", "if"),
        (
            "fn f(flag:bool) { wh¦ val true = flag && flag {}; }",
            "while",
        ),
        (
            "fn f(flag:bool) { i¦ val true = flag == !flag /* body */ {}; }",
            "if",
        ),
    ] {
        let list = complete(source).unwrap();
        let item = list.candidates.iter().find(|it| it.label == label).unwrap();
        assert_eq!(item.choice.template(), None, "{source}");
        assert!(
            !list
                .candidates
                .iter()
                .any(|it| matches!(it.label.as_str(), "if else" | "if val" | "while val")),
            "{source}"
        );
        let mut edited = source.replace('¦', "");
        let range = list.replacement.start..list.replacement.end;
        edited.replace_range(range, item.insertion.as_ref().unwrap_or(&item.label));
        let (before, after) = source.split_once('¦').unwrap();
        let (prefix, typed) = before.rsplit_once(' ').unwrap();
        assert!(label.starts_with(typed));
        assert_eq!(edited, format!("{prefix} {label}{after}"));
    }
}

#[test]
fn assignment_rhs_blocks_do_not_open_statement_slots_before_the_semicolon() {
    for (rhs, allow_else) in [("{ 1 }", false), ("if true { 1 }", true)] {
        let source = format!("fn f() {{ var n = 0; n = {rhs} ¦; }}");
        let list = complete(&source);
        let items = list
            .as_ref()
            .map_or(&[][..], |list| list.candidates.as_slice());
        assert!(
            items.iter().all(|it| it.choice.template().is_none()),
            "{source}"
        );
        assert_eq!(
            items.iter().any(|it| it.label == "else"),
            allow_else,
            "{source}"
        );
    }
}

#[test]
fn else_requires_a_finished_operand_and_an_unoccupied_branch() {
    for (source, expected) in [
        ("fn f() { if true { 1 } el¦ /* keep */ else { 2 } }", false),
        ("fn f() { if true { 1 } el¦ /* keep */ { 2 } }", true),
        (
            "fn f() { val Some(x) = next() el¦ // keep\r\n else { return; }; }",
            false,
        ),
        ("fn f() { val Some(x) = if ready() ¦; }", false),
        ("fn f() { val Some(x) = next(1 ¦; }", false),
        ("fn f() { val Some(x) = (next(1) ¦; }", false),
        ("fn f() { val Some(x) = items[next(1) ¦; }", false),
        ("fn f() { val Some(x) = next(1) ¦; }", true),
        ("fn f() { val Some(x) = next(inner() ¦; }", false),
        ("fn f() { val Some(x) = next(1 ¦); }", false),
        ("fn f() { val Some(x) = next(inner()) ¦; }", true),
    ] {
        let offered = complete(source)
            .is_some_and(|list| list.candidates.iter().any(|item| item.label == "else"));
        assert_eq!(offered, expected, "{source}");
    }
}

#[test]
fn closure_templates_require_a_contextual_function_value() {
    for (source, template) in [
        ("fn f() { val callback: fn() = ¦; }", Some("|| { $0 }")),
        ("fn f<T>() -> fn(T) -> T { cl¦ }", Some("|${1:arg}| { $0 }")),
        ("fn f() { val unknown = cl¦; }", None),
        ("fn f() { val x: fn(i32) = cl¦(value); }", None),
        ("fn f() { val x: fn(i32) = module::cl¦; }", None),
        ("const C: fn() = cl¦;", None),
    ] {
        let result = complete(source).unwrap_or_else(|| panic!("missing list for {source}"));
        let closure = result
            .candidates
            .iter()
            .find(|item| item.label == "closure");
        assert_eq!(
            closure.map(|item| item.kind),
            template.map(|_| CompletionKind::Snippet),
            "{source}"
        );
        assert_eq!(
            closure.and_then(|item| item.choice.template()),
            template,
            "{source}"
        );
    }
}

#[test]
fn structural_choices_follow_the_replaced_words_grammar_slot() {
    for (source, expected) in [
        (
            "mod m { ¦ }",
            &["async fn", "enum", "fn", "impl", "struct", "trait"][..],
        ),
        (
            "fn f() { ¦ }",
            &[
                "async fn",
                "fn",
                "for",
                "if",
                "if else",
                "if val",
                "loop",
                "match",
                "val",
                "val else",
                "var",
                "while",
                "while val",
            ],
        ),
        (
            "fn f() { call(¦, 1); }",
            &[
                "for",
                "if",
                "if else",
                "if val",
                "loop",
                "match",
                "while",
                "while val",
            ],
        ),
        (
            "fn f() { val x = ¦; }",
            &[
                "for",
                "if",
                "if else",
                "if val",
                "loop",
                "match",
                "while",
                "while val",
            ],
        ),
        ("fn f() { val y = \"{x¦}\"; }", &[]),
        ("fn f() { if¦ ready {} }", &[]),
        ("fn f() { val¦ Some(x) = next() else { return; }; }", &[]),
    ] {
        let list = complete(source).unwrap_or_else(|| panic!("missing completion at {source}"));
        let templates: Vec<_> = list
            .candidates
            .iter()
            .filter(|item| item.choice.template().is_some())
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(templates, expected, "{source}");
        for item in &list.candidates {
            if let Some(snippet) = item.choice.template() {
                assert!(!snippet.contains("${"), "{source}: {snippet}");
            }
        }
    }
}

#[test]
fn incomplete_operands_keep_their_namespace_and_continuations() {
    for (source, present, absent) in [
        (
            "fn f(x:bool) { if ¦",
            &["x", "val"][..],
            &["var", "break"][..],
        ),
        ("fn f(x:bool) { if val Some(y) = ¦", &["x"], &["val", "y"]),
        (
            "const MAX = 42; const C: i32 = m¦;",
            &["MAX", "true", "false"],
            &["async", "for", "if", "if else", "loop", "match", "while"],
        ),
        (
            "const C: i32 = { f¦ };",
            &["false"],
            &["async fn", "fn", "val", "var", "static", "if"],
        ),
        (
            "trait T { const C: bool = ¦; }",
            &["true", "false"],
            &["if", "match", "loop"],
        ),
        ("fn f(x:i32) { match ¦", &["x"], &["val", "break"]),
        (
            "const OK = true; fn f(x:bool) { match x { ¦",
            &["OK", "true"],
            &["x", "f"],
        ),
        ("fn f(x:i32) { loop { break ¦ } }", &["x"], &["val"]),
        ("fn f(x:i32) { match x { _ if ¦", &["x"], &["val"]),
        (
            "fn f(x:i32) { if true {} ¦",
            &["x", "else", "val"],
            &["await"],
        ),
        ("fn f(x:i32) { val result = x as ¦", &["i32"], &["x", "f"]),
        ("struct X {} impl Show for ¦", &["X"], &["impl", "val"]),
        ("trait A {} fn f<T>() where T: ¦", &["A"], &["bool", "f"]),
        ("fn f<T>() where ¦", &["T"], &["val", "f"]),
        (
            "fn f(x:i32) { val s = \"{x¦}\"; }",
            &["x"],
            &["val", "if", "i32", "crate"],
        ),
    ] {
        let list = complete(source).unwrap_or_else(|| panic!("missing completion at {source}"));
        let has = |name: &str| list.candidates.iter().any(|it| it.label == name);
        for name in present {
            assert!(has(name), "missing {name} at {source}");
        }
        for name in absent {
            assert!(!has(name), "unexpected {name} at {source}");
        }
    }
}

#[test]
fn positional_attribute_arguments_survive_a_missing_close() {
    for (source, label) in [
        ("#[cfg(¦", "test"),
        ("#[cfg(te¦)] mod tests {}", "test"),
        ("#[derive(Debug, ¦)] struct S {}", "Eq"),
        ("#[derive(¦", "Eq"),
        ("#[allow(¦", "unused_parameter"),
        ("#[expect(unused_¦", "unused_parameter"),
        ("#[deny(unused_binding, ¦)] fn f() {}", "reason"),
        (
            "#[warn(unused_binding, unused_¦)] fn f() {}",
            "unused_parameter",
        ),
    ] {
        let list = complete(source).unwrap_or_else(|| panic!("missing completion at {source}"));
        assert!(
            list.candidates.iter().any(|item| item.label == label),
            "{source}"
        );
        assert!(
            list.candidates
                .iter()
                .all(|it| it.kind == CompletionKind::Attribute),
            "{source}"
        );
    }
}

#[test]
fn fields_and_variants_complete_member_policy_without_item_controls() {
    for source in [
        "struct S { #[¦allow(non_snake_case)] val value: i32 }",
        "enum E { #[¦allow(non_upper_camel_case)] Item(i32) }",
    ] {
        let list = complete(source).unwrap();
        let labels = list
            .candidates
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["allow", "deny", "expect", "warn"], "{source}");
    }
    let list = complete("enum E { First, #[expect(non_upper_c¦)] second { code: i32 } }").unwrap();
    assert!(
        list.candidates
            .iter()
            .any(|item| item.label == "non_upper_camel_case")
    );
}

#[test]
fn test_controls_follow_the_module_item_and_preserve_existing_arguments() {
    for (source, test, cfg) in [
        ("mod m { #[¦derive] fn f() {} }", true, Some("cfg(test)")),
        ("#[¦cfg(test)] mod tests {}", false, Some("cfg")),
        ("trait T { #[¦derive] fn f(); }", false, None),
    ] {
        let list = complete(source).unwrap();
        let candidate = |name: &str| list.candidates.iter().find(|item| item.label == name);
        assert_eq!(candidate("test").is_some(), test, "{source}");
        assert_eq!(
            candidate("cfg").map(|item| item.insertion.as_deref().unwrap_or(&item.label)),
            cfg,
            "{source}"
        );
    }
}

#[test]
fn trivia_and_string_boundaries_never_fall_back_to_names() {
    for source in [
        "fn f() { // disabled¦",
        "fn f() { /* disabled¦",
        "fn f() { \"unterminated¦",
        "fn f() { r#\"{quiet¦}\"#",
        "fn f() { \"text¦{x}\"",
        "fn f() { \"{x}¦\"",
        "fn f() { \"{x:¦?}\"",
        "#[allow(\"unused_¦\")] fn f() {}",
        "#[deny(unused_binding, reason = \"unused_¦\r\nparameter\")] fn f() {}",
    ] {
        assert!(complete(source).is_none(), "{source}");
    }
}

#[test]
fn a_qualifier_preserves_the_required_kind_of_name() {
    for (source, present, absent) in [
        (
            "mod m { pub fn f() {} pub const C = 0; } fn g() { match 0 { m::f¦",
            "C",
            "f",
        ),
        (
            "mod m { pub trait T {} pub struct S {} } fn f<U: m::¦",
            "T",
            "S",
        ),
    ] {
        let list = complete(source).unwrap();
        assert!(
            list.candidates
                .iter()
                .all(|item| !matches!(item.choice, super::Insertion::Invoke(_))),
            "{source}"
        );
        assert!(
            list.candidates.iter().any(|it| it.label == present),
            "{source}"
        );
        assert!(
            !list.candidates.iter().any(|it| it.label == absent),
            "{source}"
        );
    }
}

#[test]
fn local_functions_and_statics_start_a_fresh_generic_environment() {
    for (source, expected) in [
        (
            "impl<T> S<T> { fn pick<U>(self, x: ¦) {} }",
            &["Self", "T", "U"][..],
        ),
        (
            "impl<T> S<T> { fn pick<U>(self) { fn inner<V>(x: ¦) {} } }",
            &["V"],
        ),
        ("fn f<T>() { static val seed: ¦ = 0; }", &[]),
    ] {
        let list = complete(source).unwrap();
        let parameters: Vec<_> = list
            .candidates
            .iter()
            .filter(|it| it.kind == CompletionKind::TypeParameter)
            .map(|it| it.label.as_str())
            .collect();
        assert_eq!(parameters, expected, "{source}");
    }
}

#[test]
fn jump_targets_are_loop_bodies_in_the_nearest_callable() {
    for (source, jumps, local_static) in [
        ("fn f() { loop { ¦", true, true),
        ("fn f() { while ¦ {}", false, false),
        ("fn f() { for x in { ¦ } {} }", false, true),
        ("fn f() { loop { while ¦ {} } }", true, false),
        ("fn f() { loop { val g = |x:i32| { ¦ }; } }", false, false),
        ("fn f() { loop { async { ¦", false, false),
        ("fn f() { loop { fn nested() { ¦", false, true),
        ("fn f() { loop { val g = || loop { ¦", true, false),
        ("fn f() { loop {} ¦", false, true),
    ] {
        let list = complete(source).unwrap();
        let has = |name| list.candidates.iter().any(|it| it.label == name);
        assert!(!has("await") && !has("const"), "{source}");
        assert_eq!(has("break"), jumps, "{source}");
        assert_eq!(has("continue"), jumps, "{source}");
        assert_eq!(has("static"), local_static, "{source}");
    }
}
