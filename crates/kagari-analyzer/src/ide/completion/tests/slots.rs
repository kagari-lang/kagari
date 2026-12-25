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
        ("fn foo(¦) {}", &[]),
        ("trait A { fn get(s¦", &["self"]),
        ("impl S { fn get(self, ¦) {} }", &[]),
        ("impl S { fn get(¦", &["self"]),
        ("fn f() { val g = |p¦: i32| p; }", &[]),
        ("fn f<¦>() {}", &[]),
        ("pub fn ne¦", &[]),
        ("enum E { Name { ¦ } }", &[]),
        ("pub(super) native ¦", &["async", "fn", "struct"]),
        ("pub async f¦", &["fn"]),
        ("value ¦", &["struct"]),
        ("static ¦", &["val", "var"]),
        ("pub(¦)", &["crate", "super"]),
        ("trait A { ¦ }", &["async", "const", "fn", "native", "type"]),
        ("trait A { pub ¦", &[]),
        ("fn f() { while true { break ¦ } }", &[]),
        ("impl A { ¦", &["async", "const", "fn", "native", "pub"]),
        ("impl A { pub ¦", &["async", "const", "fn", "native"]),
        ("impl Read f¦", &["for", "where"]),
        ("impl Read for Set ¦", &["where"]),
        ("fn f<T>() -> T wh¦", &["where"]),
        ("fn f() { for (a,b) i¦", &["in"]),
        ("fn f() { if yes {} else ¦", &["if"]),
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
            !list.deferred_imports && list.imports.is_empty(),
            "{source}"
        );
        assert!(
            list.candidates
                .iter()
                .all(|item| item.kind == CompletionKind::Keyword),
            "{source}"
        );
        let labels: Vec<_> = list
            .candidates
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(labels, expected, "{source}");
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
