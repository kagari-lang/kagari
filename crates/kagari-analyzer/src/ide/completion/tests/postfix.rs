use super::{CompletionKind, Insertion, analyze, analyze_with};
use crate::{
    AnalyzerQueries,
    ide::completion::{CompletionList, CompletionRelevance},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::convert::identity;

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
