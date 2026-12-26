use crate::tests::analyze_with_standard;
use crate::typeck::table::CallTarget;
use kagari_hir::hir::expr::ExprKind;
use kagari_source::diagnostic::DiagnosticKind;
use kagari_source::source::SourceFile;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn body_constraints_use_later_arguments_and_local_uses() {
    for body in [
        "val xs = Vec::from([]); xs.push(42);",
        "val xs = Vec::new(); xs.push(42);",
        "val xs = HashSet::new(); xs.insert(42);",
        "val xs = HashMap::new(); xs.insert(1, true);",
        "var xs = []; xs = [42];",
        "consume(Marker { value: 7 }, 1);",
        "val callback = |x| x + 1; callback(41);",
        "apply(|x| x + 1, 41);",
        "val checked: Result<Vec<i32>, String> = Ok(Vec::from([42]));",
        "val checked: Result<Vec<i32>, String> = apply(|x| Ok(Vec::from([x])), 42);",
        "val checked: Option<Result<Vec<i32>, String>> = apply(|x| Some(Ok(Vec::from([x]))), 42);",
    ] {
        let source = SourceFile::new(
            "body-inference.kgr",
            format!(
                "use std::collections::{{HashMap, HashSet}}; struct Marker<T> {{ val value: i32 }} fn consume<T>(marker: Marker<T>, seed: T) {{}} fn apply<T, U>(callback: fn(T) -> U, value: T) -> U {{ callback(value) }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(
            analysis.diagnostics().is_empty(),
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert!(analysis.into_codegen().is_ok());
    }
}

#[test]
fn map_receiver_keeps_its_owner_and_each_independent_argument() {
    let int = Ty::builtin(BuiltinType::I32);
    for (annotation, before, arguments) in [
        ("", "", [Ty::error(), Ty::error()]),
        ("", "m.get(1);", [int.clone(), Ty::error()]),
        (
            "",
            "m.insert(1, true);",
            [int, Ty::builtin(BuiltinType::Bool)],
        ),
        (
            ": HashMap<f32, _>",
            "",
            [Ty::builtin(BuiltinType::F32), Ty::error()],
        ),
        (
            "",
            "m.insert(1.0f32, true);",
            [
                Ty::builtin(BuiltinType::F32),
                Ty::builtin(BuiltinType::Bool),
            ],
        ),
    ] {
        let source = SourceFile::new(
            "map.kgr",
            format!(
                "use std::collections::HashMap; fn main(){{ val m{annotation} = HashMap::new(); {before}m. }}"
            ),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        let facts = analysis.facts();
        let module = &facts.lowered.module;
        let table = &facts.typed.type_table;
        let receiver = module
            .nodes
            .expressions()
            .find_map(|(id, expr)| {
                if let ExprKind::Field { receiver, .. } = expr.kind
                    && module.expr_span(id).start == source.text().rfind("m.").unwrap()
                {
                    table.expr_type(receiver)
                } else {
                    None
                }
            })
            .unwrap();
        let TyKind::Struct(map) = receiver.kind() else {
            panic!("{receiver:?}")
        };
        assert_eq!(map.arguments, arguments);
        let constructor = module
            .nodes
            .expressions()
            .find_map(|(id, expr)| {
                (matches!(expr.kind, ExprKind::Call { .. })
                    && module.expr_span(id).start == source.text().find("HashMap::new").unwrap())
                .then(|| table.expr_type(id))
            })
            .unwrap();
        assert_eq!(constructor, Some(receiver));
        if arguments[0] == Ty::builtin(BuiltinType::F32) {
            let mut failures = Vec::new();
            let mut holes = Vec::new();
            for diagnostic in analysis.diagnostics() {
                let span = diagnostic.span.unwrap();
                let site = &source.text()[span.start..span.end];
                match &diagnostic.kind {
                    DiagnosticKind::GenericBoundNotSatisfied {
                        type_name,
                        trait_name,
                    } => {
                        assert_eq!(type_name, "f32");
                        failures.push((site, trait_name.as_str()));
                    }
                    DiagnosticKind::CannotInferGenericArgument {
                        function_name,
                        parameter,
                    } => {
                        holes.push((site, function_name.as_str(), parameter.as_str()));
                    }
                    DiagnosticKind::ExpectedFieldName
                    | DiagnosticKind::UnknownTypeAnnotation { .. } => {}
                    other => panic!("unexpected diagnostic {other:?}"),
                }
            }
            failures.sort_unstable();
            let origin = if annotation.is_empty() {
                assert!(holes.is_empty());
                "HashMap::new"
            } else {
                assert_eq!(holes, [("HashMap::new", "new", "V")]);
                "HashMap<f32, _>"
            };
            assert_eq!(failures, [(origin, "Eq"), (origin, "Hash")]);
        }
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn unresolved_body_variables_and_conflicting_uses_are_rejected() {
    for body in [
        "val xs = [];",
        "val xs = Vec::from([]); xs.push(1); xs.push(true);",
        "val xs: List<i32> = Vec::from([]); xs.push(1);",
        "val checked: Result<Vec<i32>, bool> = apply(|x| Result<Vec<i32>, String>::Ok(Vec::from([x])), 42);",
        "val checked: Result<i32, String> = apply(|x| Ok([x]), 42);",
    ] {
        let source = SourceFile::new(
            "body-inference-errors.kgr",
            format!(
                "use std::collections::List; fn apply<T,U>(callback: fn(T) -> U, value: T) -> U {{ callback(value) }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(!analysis.diagnostics().is_empty(), "{body}");
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn declared_bound_inference_follows_unique_nested_implementations() {
    let source = SourceFile::new(
        "nested-bound-inference.kgr",
        r#"
struct Sink<T> { val seed: i32 }
struct Wrap<C> { val inner: C }
trait Accept<T> { fn accept(self, value: T); }
impl<T> Accept<T> for Sink<T> { fn accept(self, value: T) {} }
impl<T, C: Accept<T>> Accept<T> for Wrap<C> {
    fn accept(self, value: T) { self.inner.accept(value); }
}
fn apply<T, C: Accept<T>>(value: T, target: C) { target.accept(value); }
fn main() {
    val sink: Wrap<Sink<Result<i32, String>>> = Wrap { inner: Sink { seed: 0 } };
    apply(Ok(42), sink);
}
"#,
    );
    let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    assert!(analysis.into_codegen().is_ok());

    let ambiguous = SourceFile::new(
        "ambiguous-bound-inference.kgr",
        r#"
struct Sink { val seed: i32 }
trait Accept<T> { fn accept(self, value: T); }
impl Accept<i32> for Sink { fn accept(self, value: i32) {} }
impl Accept<bool> for Sink { fn accept(self, value: bool) {} }
fn choose<T, C: Accept<T>>(target: C) -> T { loop {} }
fn main() { val value = choose(Sink { seed: 0 }); }
"#,
    );
    let analysis = analyze_with_standard(&ambiguous).expect("installed declaration analysis");
    assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
        diagnostic.kind,
        DiagnosticKind::CannotInferGenericArgument { .. }
    )));
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn explicit_enum_arguments_check_units_payloads_and_constraints() {
    for (body, valid) in [
        ("val value = Token<i32>::Empty;", true),
        ("val value = Token<bool>::Empty();", false),
        ("val value = Token<i32>::Data(7);", true),
        ("val value = Token<i32>::Data(false);", false),
        ("val value = Token<>::Empty;", false),
        ("val value = Token<i32, bool>::Empty;", false),
        ("val value = Token<Missing>::Empty;", false),
        ("val value = Key<f32>::Empty;", false),
        ("val value = Token<HashMap<f32, bool>>::Empty;", false),
        ("val value: Token<bool> = Token<i32>::Empty;", false),
        ("val value = Token<i32>::Missing;", false),
        ("val value = HashMap<i32>::new();", false),
    ] {
        let source = SourceFile::new(
            "explicit-enum.kgr",
            format!(
                "use std::collections::HashMap; use std::hash::{{Hash}};\nenum Token<T> {{ Empty, Data(T) }} enum Key<T: Eq + Hash> {{ Empty }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid, "{body}");
    }
}

#[test]
fn nominal_and_call_constraints_share_recursive_comparable_binders() {
    let source = SourceFile::new(
        "shared-bounds.kgr",
        "struct Key<T: PartialEq> { val value: i32 } fn consume<T: PartialEq>(value: T) {} fn make<T: PartialEq>(value: T) -> Key<(T, i32)> { consume((value, 7)); Key { value: 42 } } fn main() -> i32 { make(true).value }",
    );
    let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    assert!(analysis.into_codegen().is_ok());
    let unconstrained = SourceFile::new(
        "missing-bound.kgr",
        "struct Key<T: PartialEq> { val value: i32 } fn consume<T: PartialEq>(value: T) {} fn make<T>(value: T) -> Key<(T, i32)> { consume((value, 7)); Key { value: 42 } }",
    );
    let analysis = analyze_with_standard(&unconstrained).expect("installed declaration analysis");
    assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
        diagnostic.kind,
        DiagnosticKind::GenericBoundNotSatisfied { .. }
    )));
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn partial_nominal_arguments_check_known_outer_standard_constraints() {
    for (bound, argument, rejected_traits) in [
        ("Eq + Hash", "[Missing]", &["Eq", "Hash"][..]),
        // PartialEq and Eq defer their unknown element bounds. The missing
        // Hash implementation fails on the known outer type.
        ("PartialEq", "Vec<Missing>", &[]),
        ("Eq + Hash", "Vec<Missing>", &["Hash"]),
        ("Eq + Hash", "Missing", &[]),
        ("PartialOrd", "[Missing]", &["PartialOrd"]),
        ("Neg", "HashMap<i32, Missing>", &["Neg"]),
        ("Iterable", "[Missing]", &[]),
        ("Iterable", "(Missing, i32)", &["Iterable"]),
        ("PartialEq", "(Missing, i32)", &[]),
    ] {
        let source = SourceFile::new(
            "partial-bound.kgr",
            format!(
                "use std::collections::HashMap; use std::hash::Hash; use std::ops::Neg; struct Restricted<T: {bound}> {{ val value: i32 }} fn take(value: Restricted<{argument}>) {{}}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let diagnostics = analysis.diagnostics();
        let mut rejected = Vec::new();
        let mut unresolved_annotation = false;
        for diagnostic in diagnostics {
            match &diagnostic.kind {
                DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. } => {
                    rejected.push(trait_name.as_str())
                }
                DiagnosticKind::UnknownType { type_name, .. } if type_name.contains("Missing") => {
                    unresolved_annotation = true
                }
                other => panic!("{bound}: {argument}: unexpected diagnostic {other:?}"),
            }
        }
        rejected.sort_unstable();
        assert!(
            unresolved_annotation,
            "{bound}: {argument}: {diagnostics:?}"
        );
        assert_eq!(
            rejected, rejected_traits,
            "{bound}: {argument}: {diagnostics:?}"
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn partial_annotations_preserve_independent_container_constraint_errors() {
    // A diverging initializer isolates annotation diagnostics from constructor
    // applications, which independently validate their inferred key arguments.
    for template in [
        "struct Item { val field: TYPE }",
        "enum Item { Data(TYPE) }",
        "fn take(value: TYPE) {}",
        "fn make() -> TYPE { loop {} }",
        "const value: TYPE = 0;",
        "fn main() { val value: TYPE = loop {}; }",
        "struct Marker<T> { val value: i32 } fn main() { Marker<TYPE> { value: 7 }; }",
    ] {
        for (annotation, rejected_keys) in [
            ("HashMap<f32, Missing>", &["f32"][..]),
            ("HashMap<Missing, i32>", &[]),
            ("HashMap<i32, (Missing, HashSet<f32>)>", &["f32"]),
            // A map lacks Hash and its f32 key violates the Eq bound. Check
            // the outer and inner key diagnostics independently.
            (
                "HashMap<HashMap<f32, Missing>, i32>",
                &["HashMap<f32, _>", "f32"],
            ),
        ] {
            let text = format!(
                "use std::collections::{{HashMap, HashSet}}; {}",
                template.replace("TYPE", annotation)
            );
            let source = SourceFile::new("partial-constraints.kgr", text.clone());
            let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
            let mut actual = analysis
                .diagnostics()
                .iter()
                .filter_map(|diagnostic| match &diagnostic.kind {
                    DiagnosticKind::GenericBoundNotSatisfied {
                        type_name,
                        trait_name,
                    } => Some((type_name.as_str(), trait_name.as_str())),
                    _ => None,
                })
                .collect::<Vec<_>>();
            actual.sort_unstable();
            let expected = rejected_keys
                .iter()
                .flat_map(|key| [(*key, "Eq"), (*key, "Hash")])
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{text}: {:?}", analysis.diagnostics());
            assert!(analysis.into_codegen().is_err(), "{text}");
        }
    }
}

#[test]
fn explicit_struct_arguments_check_identity_arity_bounds_and_fields() {
    for (body, valid) in [
        ("val value = Marker<i32> { value: 7 };", true),
        ("val value = Marker<HashMap<i32, bool>> { value: 7 };", true),
        (
            "val value = Marker<HashMap<f32, bool>> { value: 7 };",
            false,
        ),
        ("val value = Marker<> { value: 7 };", false),
        ("val value = Marker<i32, bool> { value: 7 };", false),
        ("val value = Marker<Missing> { value: 7 };", false),
        ("val value = Marker<i32> { value: false };", false),
        ("val value: Marker<bool> = Marker<i32> { value: 7 };", false),
        ("val value = Key<f32> { value: 7 };", false),
    ] {
        let source = SourceFile::new(
            "explicit-constructor.kgr",
            format!(
                "use std::collections::HashMap; use std::hash::{{Hash}};\nstruct Marker<T> {{ val value: i32 }} struct Key<T: Eq + Hash> {{ val value: i32 }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn earlier_constructor_members_supply_context_to_later_members() {
    for (body, valid) in [
        (
            "fn main() { Fixed { marker: Marker { value: 7 }, seed: 1 }; }",
            true,
        ),
        (
            "fn main() { Bundle { seed: 1, marker: Marker { value: 7 } }; }",
            true,
        ),
        (
            "fn main() { Packet::Data(true, Marker { value: 7 }); }",
            true,
        ),
        (
            "fn forward<T>(seed: T) { Bundle { seed: seed, marker: Marker { value: 7 } }; Packet::Data(seed, Marker { value: 7 }); }",
            true,
        ),
        (
            "fn main() { Bundle { seed: 1, marker: Marker { value: false } }; }",
            false,
        ),
        (
            "fn main() { Packet::Data(true, Marker { value: false }); }",
            false,
        ),
    ] {
        let source = SourceFile::new(
            "member-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} struct Bundle<T> {{ val seed: T, val marker: Marker<T> }} struct Fixed<T> {{ val marker: Marker<bool>, val seed: T }} enum Packet<T> {{ Data(T, Marker<T>) }} {body}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn local_container_annotations_enforce_the_same_key_bounds_as_signatures() {
    for (source, key, missing) in [
        (
            "use std::collections::HashMap; fn main() { val value: HashMap<f32, i32> = HashMap::new(); }",
            "f32",
            &["Eq", "Hash"][..],
        ),
        (
            "use std::collections::{HashSet};\nfn main() { val value: HashSet<f32> = HashSet::new(); }",
            "f32",
            &["Eq", "Hash"],
        ),
        (
            "use std::collections::HashMap; fn main() { val value: Vec<HashMap<f32, i32>> = Vec::from([]); }",
            "f32",
            &["Eq", "Hash"],
        ),
        (
            "use std::collections::{HashSet};\nfn make<T>() { val value: HashSet<T> = HashSet::new(); }",
            "T",
            &["Eq", "Hash"],
        ),
        (
            "use std::collections::HashMap; use std::hash::Hash; fn make<T: Hash>() { val value: HashMap<T, i32> = HashMap::new(); }",
            "T",
            &["Eq"],
        ),
        (
            "use std::collections::{HashSet};\nuse std::hash::{Hash};\nfn make<T: Eq + Hash>() { val value: HashSet<T> = HashSet::new(); }",
            "T",
            &[],
        ),
        (
            "use std::collections::HashMap; fn main() { val value: HashMap<i32, bool> = HashMap::new(); }",
            "i32",
            &[],
        ),
    ] {
        let analysis = analyze_with_standard(&SourceFile::new("key-context.kgr", source))
            .expect("installed declaration analysis");
        let valid = missing.is_empty();
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{source}: {:?}",
            analysis.diagnostics()
        );
        let mut rejected = analysis
            .diagnostics()
            .iter()
            .filter_map(|d| match &d.kind {
                DiagnosticKind::GenericBoundNotSatisfied {
                    type_name,
                    trait_name,
                } => {
                    assert_eq!(type_name, key);
                    Some(trait_name.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        rejected.sort_unstable();
        assert_eq!(rejected, missing, "{source}: {:?}", analysis.diagnostics());
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn bound_failures_belong_to_independent_bindings_and_calls_not_their_uses() {
    let text = include_str!("../../../../tests/fixtures/analysis/bound-origins.kgr");
    let source = SourceFile::new("bound-origins.kgr", text);
    let analysis = analyze_with_standard(&source).unwrap();
    let mut actual = Vec::new();
    for diagnostic in analysis.diagnostics() {
        let DiagnosticKind::GenericBoundNotSatisfied {
            type_name,
            trait_name,
        } = &diagnostic.kind
        else {
            panic!("unexpected diagnostic {diagnostic:?}");
        };
        assert_eq!(type_name, "f32");
        actual.push((diagnostic.span.unwrap().start, trait_name.as_str()));
    }
    actual.sort_unstable();
    let mut expected = ["HashMap<f32, bool>", "HashMap::new::<f32, bool>"]
        .into_iter()
        .flat_map(|site| text.match_indices(site))
        .flat_map(|(start, _)| [(start, "Eq"), (start, "Hash")])
        .collect::<Vec<_>>();
    // The annotation owns Tag<i32>, not make's Tag<bool>, a method's U,
    // pick's A or the extra impl predicate on Duo's second argument.
    for site in [
        "Checked<f32>",
        "make(1.0f32)",
        "tagged.check",
        "t.carry",
        "pick(2.0f32",
        "Duo { a:",
        "duo.both",
        "Checked { value: 1.0f32 }",
    ] {
        assert!(text.contains(site), "missing fixture site {site}");
        expected.extend(text.match_indices(site).map(|(start, _)| (start, "Tag")));
    }
    expected.sort_unstable();
    assert_eq!(actual, expected, "{text}");
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn empty_container_context_is_shared_by_all_expression_positions() {
    for body in [
        "fn make() -> [i32] { [] }",
        "use std::collections::HashMap; fn make() -> HashMap<i32, bool> { HashMap::new() }",
        "use std::collections::{HashSet};\nfn make() -> HashSet<i32> { HashSet::new() }",
        "use std::collections::{HashMap, HashSet};\nfn take(values: Vec<i32>, map: HashMap<i32, bool>, set: HashSet<i32>) {} fn main() { take(Vec::from([]), HashMap::new(), HashSet::new()); }",
        "use std::collections::{HashMap, HashSet};\nstruct Values { val array: Vec<i32>, val map: HashMap<i32, bool>, val set: HashSet<i32> } fn main() { Values { array: Vec::from([]), map: HashMap::new(), set: HashSet::new() }; }",
        "use std::collections::HashMap; fn main() { var map: HashMap<i32, bool> = HashMap::new(); map = HashMap::new(); }",
    ] {
        let source = SourceFile::new("empty-context.kgr", body);
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(
            analysis.diagnostics().is_empty(),
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert!(analysis.into_codegen().is_ok());
    }
    for source in [
        "use std::collections::HashMap; fn make() -> HashMap<i32, bool> { HashMap::new(1) }",
        "use std::collections::{HashMap, HashSet};\nfn make() -> HashMap<i32, bool> { HashSet::new() }",
        "fn make() -> [i32] { [true] }",
    ] {
        let analysis = analyze_with_standard(&SourceFile::new("invalid-empty-context.kgr", source))
            .expect("installed declaration analysis");
        assert!(analysis.into_codegen().is_err(), "{source}");
    }
}

#[test]
fn assignment_context_uses_checked_target_types_without_bypassing_writeability() {
    for (body, valid) in [
        (
            "var value: Marker<i32> = Marker { value: 1 }; value = Marker { value: 2 };",
            true,
        ),
        (
            "val value: Box = Box { marker: Marker { value: 1 } }; value.marker = Marker { value: 2 };",
            true,
        ),
        (
            "val values: Vec<Marker<i32>> = Vec::from([Marker { value: 1 }]); values[0] = Marker { value: 2 };",
            true,
        ),
        (
            "var value: Marker<i32> = Marker { value: 1 }; value = Marker { value: true };",
            false,
        ),
        (
            "val value: Marker<i32> = Marker { value: 1 }; value = Marker { value: 2 };",
            false,
        ),
        (
            "var value: Token<i32> = Token::Empty; value = Token::Empty;",
            true,
        ),
    ] {
        let source = SourceFile::new(
            "assignment-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} struct Box {{ var marker: Marker<i32> }} enum Token<T> {{ Empty }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn caller_owned_binders_are_context_but_uninferred_callee_binders_are_not() {
    for (body, valid) in [
        (
            "fn relay<T>(seed: T) { consume(seed, Marker { value: 7 }); }",
            true,
        ),
        (
            "fn relay<T>() -> Marker<T> { identity(Marker { value: 7 }) }",
            true,
        ),
        (
            "fn recursive<T>(seed: T, marker: Marker<T>) { recursive(seed, Marker { value: 7 }); }",
            true,
        ),
        (
            "fn relay<T>(seed: T) { unseeded(Marker { value: 7 }); }",
            false,
        ),
    ] {
        let source = SourceFile::new(
            "binder-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} fn consume<T>(seed: T, value: Marker<T>) {{}} fn unseeded<T>(value: Marker<T>) {{}} fn identity<T>(value: T) -> T {{ value }} {body}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn generic_calls_use_result_context_and_preceding_arguments() {
    for (body, valid) in [
        (
            "val marker: Marker<i32> = identity(Marker { value: 7 });",
            true,
        ),
        ("val token: Token<bool> = empty();", true),
        ("consume(1, Marker { value: 7 });", true),
        (
            "val marker: Marker<i32> = identity(Marker { value: true });",
            false,
        ),
        ("val marker: Marker<i32> = identity(7);", false),
        ("val token = empty();", false),
    ] {
        let source = SourceFile::new(
            "generic-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} enum Token<T> {{ Empty }} fn identity<T>(value: T) -> T {{ value }} fn empty<T>() -> Token<T> {{ Token::Empty }} fn consume<T>(seed: T, marker: Marker<T>) {{}} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn trait_parameter_context_keeps_targets_through_invalid_payloads() {
    for (arguments, valid) in [
        ("Marker { value: 7 }, Token::Empty", true),
        ("Marker { value: true }, Token::Empty", false),
        ("Marker { value: 7 }", false),
        ("Marker { value: 7 }, Token::Empty, missing", false),
    ] {
        let source = SourceFile::new(
            "trait-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} enum Token<T> {{ Empty }} trait Take {{ fn take(self, marker: Marker<i32>, token: Token<bool>) -> i32; }} fn invoke<T: Take>(value: T) -> i32 {{ value.take({arguments}) }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{arguments}: {:?}",
            analysis.diagnostics()
        );
        let facts = analysis.facts();
        assert!(facts.lowered.module.nodes.expressions().any(|(id, _)| {
            facts
                .typed
                .type_table
                .call_resolution(id)
                .is_some_and(|call| matches!(call.target, CallTarget::TraitMethod { .. }))
        }));
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn concrete_call_parameters_supply_constructor_context_and_keep_errors() {
    for (body, valid) in [
        ("take(Marker { value: 7 }, Token::Empty);", true),
        ("take(Marker { value: true }, Token::Empty);", false),
        ("take(Marker { value: 7 });", false),
        ("take(Marker { value: 7 }, Token::Empty, missing);", false),
        (
            "val take = 1; take(Marker { value: 7 }, Token::Empty);",
            false,
        ),
    ] {
        let source = SourceFile::new(
            "call-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} enum Token<T> {{ Empty }} fn take(value: Marker<i32>, token: Token<bool>) {{}} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn enum_context_resolves_unit_variants_and_nested_payload_constructors() {
    for (body, valid) in [
        ("fn make() -> Packet<i32> { Packet::Empty }", true),
        ("fn make() -> Packet<i32> { Packet::Empty() }", false),
        (
            "fn make<T>() -> Packet<T> { Packet::Data(Marker { value: 7 }) }",
            true,
        ),
        (
            "fn make() { val value: Packet<bool> = Packet::Data(Marker { value: 7 }); }",
            true,
        ),
        ("fn make() { val value = Packet::Empty; }", false),
        ("fn make() -> Packet<i32> { Packet::Empty(7) }", false),
        (
            "fn make() -> Packet<i32> { Packet::Data(Marker { value: true }) }",
            false,
        ),
        ("fn make() -> Packet<i32> { Other::Empty }", false),
    ] {
        let source = SourceFile::new(
            "enum-context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} enum Packet<T> {{ Empty, Data(Marker<T>) }} enum Other<T> {{ Empty }} {body}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn return_context_reaches_control_flow_and_composite_constructors() {
    for body in [
        "fn build() -> Marker<i32> { Marker { value: 7 } }",
        "fn build<T>() -> Marker<T> { Marker { value: 7 } }",
        "fn build() -> Marker<i32> { if true { return Marker { value: 7 }; }; Marker { value: 8 } }",
        "fn build() -> Marker<i32> { if true { Marker { value: 7 } } else { Marker { value: 8 } } }",
        "fn build() -> Marker<i32> { match 0 { 0 => Marker { value: 7 }, _ => Marker { value: 8 } } }",
        "fn build() -> (Marker<i32>, [Marker<bool>]) { (Marker { value: 7 }, [Marker { value: 8 }]) }",
        "fn build() { val result: Marker<i32> = if true { Marker { value: 7 } } else { Marker { value: 8 } }; }",
    ] {
        let source = SourceFile::new(
            "return-context.kgr",
            format!("struct Marker<T> {{ val value: i32 }} {body}"),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(
            analysis.diagnostics().is_empty(),
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert!(analysis.into_codegen().is_ok());
    }
}

#[test]
fn annotated_struct_constructors_infer_phantom_parameters_and_check_fields() {
    for (body, valid) in [
        ("val marker: Marker<i32> = Marker { value: 7 };", true),
        (
            "val outer: Outer<i32> = Outer { marker: Marker { value: 7 } };",
            true,
        ),
        ("val marker: Marker<i32> = Marker { value: true };", false),
        ("val marker = Marker { value: 7 };", false),
        ("val marker: Other<i32> = Marker { value: 7 };", false),
    ] {
        let source = SourceFile::new(
            "context.kgr",
            format!(
                "struct Marker<T> {{ val value: i32 }} struct Outer<T> {{ val marker: Marker<T> }} struct Other<T> {{ val value: i32 }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}

#[test]
fn associated_output_constrains_unannotated_callback_before_numeric_defaults() {
    for (item, argument, valid) in [
        ("i32", "|item| item + 1", true),
        ("i64", "|item| item + 1", true),
        ("i32", "|item: i64| item + 1", false),
    ] {
        let source = SourceFile::new(
            "associated-callback-inference.kgr",
            format!(
                r#"
trait Source {{ type Item; fn value(self) -> Self::Item; }}
struct Feed {{ val value: {item} }}
impl Source for Feed {{ type Item = {item}; fn value(self) -> {item} {{ self.value }} }}
fn transform<S: Source<Item = T>, T, U>(source: S, callback: fn(T) -> U) -> U {{ callback(source.value()) }}
fn main() -> {item} {{ transform(Feed {{ value: 1 }}, {argument}) }}
"#
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid);
    }
}
