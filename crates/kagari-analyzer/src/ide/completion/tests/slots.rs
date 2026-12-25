//! Short editing fragments. Each caret is removed before parsing or analysis.

use super::{CompletionKind, analyze};
use crate::{AnalyzerQueries, ide::completion::CompletionList};

fn complete(marked: &str) -> Option<CompletionList> {
    let offset = marked.find('¦').unwrap();
    let text = marked.replacen('¦', "", 1);
    let (file, view) = analyze(&text);
    view.queries()
        .completion(file, offset, None, &Default::default())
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
        ("fn f() { for (a,b) i¦", &["in"]),
        ("fn f() { if yes {} else ¦", &["if", "if else"]),
        ("fn f() { val Some(x) = next() el¦", &["as", "else"]),
        ("fn f() { match x { Some(y) ¦", &["if"]),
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
            if matches!(item.label.as_str(), "async fn" | "if else") {
                assert_eq!(item.kind, CompletionKind::Snippet, "{source}");
                assert!(item.snippet.is_some(), "{source}");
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
        ("pub async f¦", "fn", Some("fn ${1:name}($2) {\n    $0\n}")),
        ("native async f¦;", "fn", Some("fn ${1:name}($2)")),
        ("trait T { ¦ }", "fn", Some("fn ${1:name}($2);$0")),
        ("impl S { native ¦ }", "fn", Some("fn ${1:name}($2);$0")),
        (
            "impl T { ¦ }",
            "async fn",
            Some("async fn ${1:name}($2) {\n    $0\n}"),
        ),
        (
            "trait T { fn f() { ¦ } }",
            "async fn",
            Some("async fn ${1:name}($2) {\n    $0\n}"),
        ),
        (
            "static val S: i32 = { f¦ };",
            "fn",
            Some("fn ${1:name}($2) {\n    $0\n}"),
        ),
        (
            "value struct S { pub v¦ }",
            "val",
            Some("val ${1:name}: ${2:i32}$0"),
        ),
        (
            "struct S { pub v¦, val id: i32 }",
            "var",
            Some("var ${1:name}: ${2:i32}$0"),
        ),
        (
            "static ¦",
            "val",
            Some("val ${1:name}: ${2:i32} = ${3:0};$0"),
        ),
        (
            "fn f() { if v¦ {} }",
            "val",
            Some("val ${1:pattern} = ${2:value}$0"),
        ),
        ("fn f() { va¦; }", "val", Some("val ${1:name} = ${2:value}")),
        (
            "fn f() { if true {} va¦ }",
            "var",
            Some("var ${1:name} = ${2:value};$0"),
        ),
        ("fn f() { match x { Some(y) ¦", "if", None),
        ("impl Read f¦", "for", None),
        ("fn f() { i¦ (ready) {} }", "if", None),
        ("fn f() { v¦ name = 1; }", "val", None),
    ] {
        let list = complete(source).unwrap_or_else(|| panic!("missing completion at {source}"));
        let mut items = list.candidates.iter().filter(|item| item.label == label);
        let item = items
            .next()
            .unwrap_or_else(|| panic!("missing {label} at {source}"));
        assert_eq!(item.snippet.as_deref(), expected, "{source}");
        assert!(items.next().is_none(), "duplicate {label} at {source}");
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
            closure.and_then(|item| item.snippet.as_deref()),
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
                "async fn", "fn", "for", "if", "if else", "loop", "match", "val", "var", "while",
            ],
        ),
        (
            "fn f() { call(¦, 1); }",
            &["if", "if else", "loop", "match"],
        ),
        ("fn f() { val x = ¦; }", &["if", "if else", "loop", "match"]),
        ("fn f() { val y = \"{x¦}\"; }", &[]),
        ("fn f() { if¦ ready {} }", &[]),
    ] {
        let list = complete(source).unwrap_or_else(|| panic!("missing completion at {source}"));
        let templates: Vec<_> = list
            .candidates
            .iter()
            .filter(|item| item.snippet.is_some())
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(templates, expected, "{source}");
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
        ("#[derive(Debug, ¦)] struct S {}", "Eq"),
        ("#[derive(¦", "Eq"),
        ("#[tool::allow(¦", "unused_parameter"),
        ("#[tool::allow(\"unused_¦", "unused_parameter"),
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
fn trivia_and_string_boundaries_never_fall_back_to_names() {
    for source in [
        "fn f() { // disabled¦",
        "fn f() { /* disabled¦",
        "fn f() { \"unterminated¦",
        "fn f() { r#\"{quiet¦}\"#",
        "fn f() { \"text¦{x}\"",
        "fn f() { \"{x}¦\"",
        "fn f() { \"{x:¦?}\"",
        "#[tool::allow(\"unused_¦\r\nparameter\")] fn f() {}",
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
        assert!(!list.allow_call, "{source}");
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
