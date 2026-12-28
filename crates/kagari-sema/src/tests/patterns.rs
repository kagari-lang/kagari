use crate::{
    AnalysisResult, AnalyzedModule, db::SemanticDb, resolver::resolved::ResolvedName,
    tests::with_standard_sources,
};
use kagari_base::span::Span;
use kagari_hir::hir::{ids::BodyOwner, pattern::PatternKind};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

mod diverging;

const POINT: &str = "struct Point { val x: i32, val y: i32 }";
const NESTED: &str = "
struct Inner<T> { val value: T, val spare: bool }
struct Outer<T> { val value: Inner<T>, val spare: i32 }
";

fn analyze_source(source: &str) -> AnalysisResult<AnalyzedModule> {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("patterns.kgr", source.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone()
}

fn check_source(source: &str) -> Vec<Diagnostic> {
    analyze_source(source).diagnostics().to_vec()
}

fn assert_pattern_diagnostics(source: &str, expected: &[&str]) {
    let diagnostics = check_source(source);
    let found = diagnostics
        .iter()
        .map(|diagnostic| match &diagnostic.kind {
            DiagnosticKind::PatternTypeMismatch { found, .. } => found.as_str(),
            other => panic!("unexpected diagnostic for {source}: {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(found, expected, "{source}: {diagnostics:?}");
}

#[test]
fn unit_patterns_preserve_applications_and_bind_only_ordinary_names() {
    let source = include_str!("../../tests/fixtures/typeck/unit-patterns.kgr");
    let result = analyze_source(source);
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    let module = &facts.lowered.module;
    let table = facts.typed.type_table();
    for function in &module.headers.functions {
        let owner = BodyOwner::Function(function.id);
        let name = function.name.as_str();
        let mut units = Vec::new();
        for (id, span) in module.nodes.body_pattern_sites(owner) {
            let spelling = &source[span.start..span.end];
            if let PatternKind::Name { local } = module.pattern(id).kind
                && matches!(spelling, "Token" | "saved" | "Alias")
            {
                assert_eq!(
                    table.local_type(local).is_some(),
                    spelling != "Token",
                    "{name}"
                );
            }
            let Some(ResolvedName::UnitConstructor(selected)) = facts.names.pattern_constructor(id)
            else {
                continue;
            };
            units.push(spelling);
            assert!(facts.names.pattern_is_irrefutable(&module.nodes, id));
            assert!(matches!(table.pattern_fields(id), Some([])), "{name}");
            assert!(table.pattern_variant_target(id).is_none());
            assert!(table.pattern_slots(id).is_none());
            let ty = table.pattern_type(id).unwrap();
            match ty.kind() {
                TyKind::Struct(token) => {
                    assert_eq!(&token.declaration, selected);
                    assert_eq!(selected.name(), Some("Token"));
                    assert!(token.arguments.is_empty());
                }
                TyKind::ValueStruct(tag) => {
                    assert_eq!(&tag.declaration, selected);
                    assert_eq!(selected.name(), Some("Tag"));
                    let argument = match name {
                        "diverging" => BuiltinType::Never,
                        "iterate" => BuiltinType::I32,
                        _ => BuiltinType::Bool,
                    };
                    assert_eq!(tag.arguments, [Ty::builtin(argument)]);
                }
                _ => panic!("unexpected unit pattern type: {ty:?}"),
            }
        }
        let expected: &[&str] = match name {
            "ordinary" | "shadow" => &[],
            "qualified" | "explicit" | "iterate" => &["api::Tag"],
            "diverging_for" => &["self::Token"],
            "alternatives" => &["Token", "Token"],
            "diverging" => &["Token", "api::Tag"],
            _ => &["Token"],
        };
        assert_eq!(units, expected, "{name}");
        if matches!(name, "shorthand" | "ordinary" | "shadow") {
            let bindings = module
                .nodes
                .body_expression_sites(owner)
                .filter(|(_, span)| {
                    matches!(&source[span.start..span.end], "Token" | "saved" | "Alias")
                })
                .map(|(id, _)| facts.names.expr_resolution(id).unwrap())
                .collect::<Vec<_>>();
            assert!(
                matches!(
                    (name, bindings.as_slice()),
                    ("shorthand", [ResolvedName::UnitConstructor(_)])
                        | ("ordinary", [ResolvedName::Local(_)])
                        | ("shadow", [ResolvedName::Local(_), ResolvedName::Local(_)])
                ),
                "{name}: {bindings:?}"
            );
        }
    }
}

#[test]
fn unit_patterns_reject_wrong_owners_and_positional_forms_without_binding() {
    for (ty, pattern, found) in [
        // The local record wins Type lookup, but only the glob supplies a Value.
        ("Token", "Token", "unit struct pattern `Token`"),
        (
            "api::Token",
            "Token()",
            "positional pattern for unit struct `Token`",
        ),
        (
            "api::Token",
            "api::Token(..)",
            "positional pattern for unit struct `api::Token`",
        ),
    ] {
        let source = format!(
            "mod api {{ pub struct Token; }} use self::api::*; struct Token {{}} \
             fn f(input: {ty}) {{ match input {{ {pattern} => () }} }}"
        );
        let result = analyze_source(&source);
        let [diagnostic] = result.diagnostics() else {
            panic!("{pattern}: {:?}", result.diagnostics());
        };
        assert!(
            matches!(&diagnostic.kind, DiagnosticKind::PatternTypeMismatch { found: reason, .. } if reason == found),
            "{diagnostic:?}"
        );
        let facts = result.facts();
        let module = &facts.lowered.module;
        let owner = BodyOwner::Function(module.headers.functions[0].id);
        let (id, _) = module.nodes.body_pattern_sites(owner).next().unwrap();
        assert!(matches!(
            facts.names.pattern_constructor(id),
            Some(ResolvedName::UnitConstructor(_))
        ));
        let table = facts.typed.type_table();
        assert!(table.pattern_fields(id).is_none());
        assert!(table.pattern_variant_target(id).is_none());
        if let PatternKind::Name { local } = module.pattern(id).kind {
            assert!(table.local_type(local).is_none());
        }
    }
}

#[test]
fn ordinary_declarations_do_not_rebind_visible_constructors_on_mismatch() {
    for (pattern, init) in [("marker", "1"), ("(marker, x)", "(1, 2)")] {
        let source = format!(
            "mod api {{ pub struct Token; }} use self::api::Token as marker; \
             fn f() {{ var {pattern} = {init}; }}"
        );
        assert_pattern_diagnostics(&source, &["unit struct pattern `marker`"]);
    }
    assert_pattern_diagnostics(
        "fn f(x: Option<i32>) { val None = x; }",
        &["refutable pattern"],
    );
}

#[test]
fn irrefutable_sites_require_explicit_unit_constructors_even_in_alternatives() {
    for body in [
        "val token = t;",
        "var (n, token) = (1, t);",
        "val Box { token } = b;",
        "val (_ | token) = t;",
        "for token in [t] {}",
    ] {
        let source = format!(
            "mod api {{ pub struct Token; }} use self::api::Token as token; \
             struct Box {{ val token: token }} fn f(t: token, b: Box) {{ {body} }}"
        );
        let diagnostics = check_source(&source);
        let [d] = diagnostics.as_slice() else {
            panic!("{body}: {diagnostics:?}")
        };
        let span = d.span.unwrap();
        assert_eq!(&source[span.start..span.end], "token");
        assert!(
            matches!(&d.kind, DiagnosticKind::PatternTypeMismatch { found, .. }
            if found.contains("introduces no binding")),
            "{body}: {d:?}"
        );
    }
}

#[test]
fn struct_pattern_rest_allows_partial_empty_and_redundant_rest() {
    for body in [
        "match input { Point { x, .. } => x }",
        "match input { Point { .. } => 0 }",
        "match input { Point { x, y: _, .. } => x }",
        "for Point { x, .. } in [input] { return x; } 0",
        "if val Point { x, .. } = input { x } else { 0 }",
        "while val Point { x, .. } = input { return x; } 0",
    ] {
        let source = format!("{POINT} fn read(input: Point) -> i32 {{ {body} }}");
        assert_pattern_diagnostics(&source, &[]);
    }
}

#[test]
fn struct_pattern_full_requires_every_declared_field() {
    for body in [
        "match input { Point { x, y } => x + y }",
        "match input { Point { y: _, x: renamed } => renamed }",
    ] {
        let source = format!("{POINT} fn read(input: Point) -> i32 {{ {body} }}");
        assert_pattern_diagnostics(&source, &[]);
    }
    assert_pattern_diagnostics(
        "struct Empty {} fn read(input: Empty) { match input { Empty {} => () } }",
        &[],
    );
    for body in [
        "match input { Point { x } => x }",
        "for Point { x } in [input] { return x; } 0",
        "if val Point { x } = input { x } else { 0 }",
        "while val Point { x } = input { return x; } 0",
    ] {
        let source = format!("{POINT} fn read(input: Point) -> i32 {{ {body} }}");
        assert_pattern_diagnostics(&source, &["missing fields: `y`"]);
    }
    assert_pattern_diagnostics(
        &format!("{POINT} fn read(input: Point) {{ match input {{ Point {{}} => () }} }}"),
        &["missing fields: `x`, `y`"],
    );
}

#[test]
fn struct_pattern_nested_generic_checks_completeness_and_substitution() {
    for (pattern, expected) in [
        (
            "Outer { value: Inner { value: answer, spare: _ }, spare: _ }",
            &[][..],
        ),
        ("Outer { value: Inner { value: answer, .. }, .. }", &[][..]),
        (
            "Outer { value: Inner { value: answer }, .. }",
            &["missing fields: `spare`"][..],
        ),
        (
            "Outer { value: Inner { value: answer, .. } }",
            &["missing fields: `spare`"][..],
        ),
        (
            "Outer { value: Inner { value: answer } }",
            &["missing fields: `spare`", "missing fields: `spare`"][..],
        ),
    ] {
        let source = format!(
            "{NESTED} fn read<T>(input: Outer<T>) -> T {{ match input {{ {pattern} => answer }} }}"
        );
        assert_pattern_diagnostics(&source, expected);
    }
    let source = format!(
        "{NESTED} fn read(input: Outer<i32>) -> i32 {{
            match input {{ Outer {{ value: Inner {{ value: true, .. }}, .. }} => 1, _ => 0 }}
        }}"
    );
    assert_pattern_diagnostics(&source, &["bool"]);
}

#[test]
fn struct_pattern_private_fields_require_rest_and_explicit_access() {
    let declarations = "
mod model {
    pub struct Packet { pub val visible: i32, val hidden: i32 }
}
use self::model::Packet;
";
    for (pattern, expected) in [
        ("Packet { visible, .. }", &[][..]),
        ("Packet { .. }", &[][..]),
        ("Packet { visible }", &["missing fields: `hidden`"][..]),
        (
            "Packet { visible: _, hidden: _, .. }",
            &["unknown field `hidden`"][..],
        ),
        (
            "Packet { visible: _, hidden: _ }",
            &["unknown field `hidden`", "missing fields: `hidden`"][..],
        ),
    ] {
        let source = format!(
            "{declarations} fn read(input: Packet) -> i32 {{ match input {{ {pattern} => 0 }} }}"
        );
        assert_pattern_diagnostics(&source, expected);
    }
}

#[test]
fn struct_pattern_duplicate_fields_do_not_satisfy_completeness() {
    for (pattern, expected) in [
        (
            "Point { x: _, x: _ }",
            &["duplicate field `x`", "missing fields: `y`"][..],
        ),
        ("Point { x: _, x: _, .. }", &["duplicate field `x`"][..]),
    ] {
        let source =
            format!("{POINT} fn read(input: Point) {{ match input {{ {pattern} => () }} }}");
        assert_pattern_diagnostics(&source, expected);
    }
}

#[test]
fn struct_pattern_unknown_fields_do_not_satisfy_completeness() {
    for (pattern, expected) in [
        (
            "Point { x: _, unknown: _ }",
            &["unknown field `unknown`", "missing fields: `y`"][..],
        ),
        (
            "Point { x: _, unknown: _, .. }",
            &["unknown field `unknown`"][..],
        ),
    ] {
        let source =
            format!("{POINT} fn read(input: Point) {{ match input {{ {pattern} => () }} }}");
        assert_pattern_diagnostics(&source, expected);
    }
}

#[test]
fn declaration_pattern_accepts_nested_generic_and_ignored_values() {
    let source = format!(
        "{NESTED}
        fn read<T>(input: (Outer<T>, bool)) -> T {{
            val (Outer {{ value: Inner {{ value: answer, .. }}, .. }}, _) = input;
            answer
        }}
        struct Empty {{}}
        fn discard() {{
            val () = ();
            val Empty {{}} = Empty {{}};
            val _ = (1, true);
            val (only,) = (1,);
            var ((left | left), right) = (only, 2);
            left += right;
        }}"
    );
    assert_pattern_diagnostics(&source, &[]);
    assert_pattern_diagnostics(
        &format!("{POINT} fn read(input: Point) {{ val Point {{ x }} = input; }}"),
        &["missing fields: `y`"],
    );
    assert_pattern_diagnostics(
        "fn wrong() { val (left, right) = (1,); }",
        &["tuple of 2 elements"],
    );
}

#[test]
fn positional_rest_requires_room_for_all_explicit_children() {
    assert_pattern_diagnostics(
        "fn f(t: (bool,)) { val (_, .., _) = t; }",
        &["tuple of 2 elements"],
    );
    assert_pattern_diagnostics(
        "enum E { V(i32) } fn f(e: E) { match e { E::V(_, .., _) => () } }",
        &["2 payload fields"],
    );
}

#[test]
fn negative_patterns_check_the_signed_value_in_the_scrutinee_domain() {
    for (ty, pattern, reason) in [
        (
            "i8",
            "-129",
            "integer literal is outside the target type range",
        ),
        ("u64", "-0", "unsigned integers do not support negation"),
    ] {
        let source = format!("fn f(x: {ty}) {{ match x {{ {pattern} => (), _ => () }} }}");
        let diagnostics = check_source(&source);
        assert!(
            matches!(&diagnostics[..], [diagnostic] if matches!(&diagnostic.kind, DiagnosticKind::InvalidLiteral { reason: found } if found == reason)),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn declaration_pattern_duplicate_names_are_checked_across_nested_fields() {
    assert_pattern_diagnostics(
        &format!(
            "{POINT} fn bad(input: (Point, i32)) {{ val (Point {{ x: same, y: _ }}, same) = input; }}"
        ),
        &["duplicate binding `same`"],
    );
    let diagnostics = check_source("fn bad() { val ((same | same), same) = (1, 2); }");
    assert!(
        diagnostics.iter().any(|diagnostic| matches!(
            &diagnostic.kind, DiagnosticKind::PatternTypeMismatch { found, .. }
                if found == "duplicate binding `same`"
        )),
        "{diagnostics:?}"
    );
    let diagnostics = check_source("fn bad() { val ((left | right), other) = (1, 2); }");
    assert!(
        diagnostics.iter().any(|diagnostic| matches!(
            &diagnostic.kind, DiagnosticKind::PatternTypeMismatch { expected, .. }
                if expected == "the same bindings in every alternative"
        )),
        "{diagnostics:?}"
    );
}

#[test]
fn declaration_pattern_else_requires_divergence_without_success_bindings() {
    for (body, expected) in [
        (
            "if flag { return; }",
            DiagnosticKind::BindingElseMustDiverge,
        ),
        (
            "value; return;",
            DiagnosticKind::UnknownName {
                name: "value".into(),
            },
        ),
    ] {
        let source = format!(
            "fn f(flag: bool) {{ val (true, value) = (flag, 1) else {{ {body} }}; value; }}"
        );
        let diagnostics = check_source(&source);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].kind, expected);
    }
}

#[test]
fn declaration_pattern_else_unreachable_breaks_do_not_join_the_enclosing_loop() {
    // A non-completing initializer and an irrefutable pattern each exclude the failure edge.
    for statement in ["val true: bool = { break 42; }", "val _ = 0"] {
        let source = format!(
            "fn f() -> i32 {{ val n = loop {{ {statement} else {{ break false; }}; break 42; }}; n }}"
        );
        assert_pattern_diagnostics(&source, &[]);
    }
    let diagnostics = check_source("fn f() { while true { val _ = 0 else { break 1; }; break; } }");
    assert!(
        matches!(diagnostics.as_slice(), [d] if d.kind == DiagnosticKind::BreakValueOutsideLoopExpression),
        "{diagnostics:?}"
    );
}

#[test]
fn declaration_pattern_diverging_variant_retains_payload_type_and_checks_shape() {
    let header = "enum E<T> { P(T, i32), N { first: T, second: i32 } } type Flag = E<bool>;";
    for (pattern, expected) in [
        ("E::P(_, x)", BuiltinType::I32),
        ("Flag::P(x, _)", BuiltinType::Bool),
        ("Flag::N { first: x, .. }", BuiltinType::Bool),
    ] {
        let source = format!(
            "{header} fn f() -> i32 {{ val {pattern} = {{ return 42; }} else {{ return 1; }}; x }}"
        );
        let file = analyze_source(&source);
        let analysis = file;
        assert!(
            analysis.diagnostics().is_empty(),
            "{source}: {:?}",
            analysis.diagnostics()
        );
        let facts = analysis.facts();
        let module = &facts.lowered.module;
        let body = module
            .function_body(module.headers.functions[0].id)
            .unwrap();
        let tail = module.block(body).tail_expr().unwrap();
        assert_eq!(
            facts.typed.type_table.expr_type(tail),
            Some(Ty::builtin(expected))
        );
    }
    assert_pattern_diagnostics(
        &format!("{header} fn f() {{ val E::P(_) = {{ return; }} else {{ return; }}; }}"),
        &["1 payload fields"],
    );
}

#[test]
fn named_variant_field_lists_require_declared_labels_and_shape() {
    let header = "enum E { Hit { x: i32, y: bool }, Tuple(i32), End }";
    for (expr, reason) in [
        ("E::Hit { x: 1 }", "missing field `y`"),
        ("E::Hit { x: 1, x: 2 }", "duplicate field `x`"),
        ("E::Hit { other: 1 }", "unknown field `other`"),
        ("E::Tuple { x: 1 }", "variant does not have named fields"),
        (
            "E::Hit { x: 1, y: true, ..e }",
            "enum variants do not support struct update",
        ),
    ] {
        let result = analyze_source(&format!("{header} fn f(e: E) -> E {{ {expr} }}"));
        let diagnostics = result.diagnostics();
        assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidStructInitializer { reason: r, .. } if r == reason)), "{expr}: {diagnostics:?}");
        if reason == "missing field `y`" {
            let facts = result.facts();
            let module = &facts.lowered.module;
            let body = module
                .function_body(module.headers.functions[0].id)
                .unwrap();
            let id = module.block(body).tail_expr().unwrap();
            let table = facts.typed.type_table();
            let (variant, owner) = table.named_variant(id).unwrap();
            assert_eq!(variant.name(), Some("Hit"));
            assert!(
                matches!(owner.map(Ty::kind), Some(TyKind::Enum(ty)) if Some(&ty.declaration) == variant.parent())
            );
            assert_eq!(table.expr_type(id), Some(Ty::error()));
            assert!(table.enum_constructor(id).is_none());
        }
    }
    for (pattern, reason) in [
        ("E::Hit { x }", "missing field `y`"),
        ("E::Hit { x, x: _, .. }", "duplicate field `x`"),
        ("E::Hit { z: _, .. }", "unknown field `z`"),
        ("E::End {}", "variant does not have named fields"),
    ] {
        let result = analyze_source(&format!(
            "{header} fn f(e: E) {{ match e {{ {pattern} => (), _ => () }} }}"
        ));
        let diagnostics = result.diagnostics();
        assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::PatternTypeMismatch {found, ..} if found == reason)), "{pattern}: {diagnostics:?}");
        if reason == "missing field `y`" {
            let facts = result.facts();
            let table = facts.typed.type_table();
            let module = &facts.lowered.module;
            let owner = BodyOwner::Function(module.headers.functions[0].id);
            let (id, variant) = module
                .nodes
                .body_pattern_sites(owner)
                .find_map(|(id, _)| Some((id, table.pattern_variant_target(id)?)))
                .unwrap();
            assert_eq!(variant.name(), Some("Hit"));
            assert!(table.pattern_variant(id).is_none());
            assert!(table.pattern_slots(id).is_none());
        }
    }
    let positional = check_source(&format!("{header} fn f() -> E {{ E::Hit(1, true) }}"));
    assert!(positional.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidCallTarget { type_name } if type_name.contains("use braces"))));
    let missing = check_source(&format!(
        "{header} fn f(e: E) {{ match e {{ E::Hit {{ y: true, .. }} | E::Tuple(_) | E::End => () }} }}"
    ));
    assert!(missing.iter().any(|d| matches!(&d.kind, DiagnosticKind::NonExhaustiveEnumMatch {uncovered_variants, ..} if uncovered_variants == &["Hit"])));
    let repeated = "enum E { First { x: bool }, Hit { x: i32, x: bool, x: i64 } }";
    let diagnostics = check_source(repeated);
    let duplicates = diagnostics
        .iter()
        .filter_map(|d| match &d.kind {
            DiagnosticKind::DuplicateField { struct_name, name }
                if struct_name == "E::Hit" && name == "x" =>
            {
                Some((d.span.unwrap(), d.related().unwrap()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut fields = repeated
        .match_indices("x:")
        .map(|(index, _)| Span::new(index, index + 1));
    let first = fields.nth(1).unwrap();
    assert_eq!(
        duplicates,
        [
            (fields.next().unwrap(), first),
            (fields.next().unwrap(), first)
        ]
    );
}

#[test]
fn declaration_pattern_refutable_forms_remain_rejected() {
    for source in [
        "fn bad() { val 1 = 1; }",
        "fn bad() { val 0..=2 = 1; }",
        "fn bad(input: Option<i32>) { val Some(value) = input; }",
        "fn bad(input: Option<i32>) { val Option::None = input; }",
        "enum E { Hit { x: i32 }, End } fn bad(e: E) { val E::Hit { x } = e; }",
        "enum Only { One(i32) } fn bad(input: Only) { val Only::One(value) = input; }",
        "fn bad(input: (Option<i32>, i32)) { val (Some(value), other) = input; }",
    ] {
        let diagnostics = check_source(source);
        assert!(
            diagnostics.iter().any(|diagnostic| matches!(
                &diagnostic.kind, DiagnosticKind::PatternTypeMismatch { expected, found }
                    if expected == "irrefutable declaration pattern" && found == "refutable pattern"
            )),
            "{source}: {diagnostics:?}"
        );
    }
}

#[test]
fn declaration_pattern_host_values_bind_without_decomposing() {
    let source = include_str!("../../tests/fixtures/native/host_patterns.kgr");
    let file = analyze_source(source);
    let facts = file.facts();
    let diagnostics = file.diagnostics();
    assert!(
        matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::PatternTypeMismatch { expected, found } if expected == "Item" && found == "struct pattern `Item`")),
        "{diagnostics:?}"
    );
    for (function, expected) in facts
        .lowered
        .module
        .headers
        .functions
        .iter()
        .zip([true, false])
    {
        assert_eq!(
            facts.typed.body_is_valid(BodyOwner::Function(function.id)),
            expected,
            "{}",
            function.name
        );
    }
}

#[test]
fn declaration_pattern_contextual_coercion_and_annotation_holes_apply_to_the_whole_value() {
    let source = "
trait Read { fn read(self) -> i32; }
struct Number { val value: i32 }
impl Read for Number { fn read(self) -> i32 { self.value } }
fn check_wide(value: i64) {}
fn read() -> i32 {
    val (reader, wide): (Read, i64) = (Number { value: 7 }, 8);
    val (integer, flag): _ = (1, true);
    val (inferred, _): (_, bool) = (integer, flag);
    check_wide(wide);
    reader.read() + inferred
}";
    assert_pattern_diagnostics(source, &[]);
    let diagnostics = check_source("fn bad() { val (integer, flag): (i32, bool) = (1, 2); }");
    assert!(!diagnostics.is_empty());
}

#[test]
fn declaration_pattern_noncompletion_retains_static_validation_and_required_initializers() {
    for source in [
        "fn read() -> i32 { val (left, right): (i32, bool) = loop {}; 0 }",
        "fn read() -> i32 { val (left, right) = loop {}; 0 }",
        "fn read() -> i32 { val saved = loop {}; 0 }",
        "fn read() -> i32 { val _ = if true { return 1; } else { return 2; }; 0 }",
    ] {
        assert_pattern_diagnostics(source, &[]);
    }
    assert_pattern_diagnostics(
        &format!("{POINT} fn read() {{ val Point {{ unknown: _, .. }} = loop {{}}; }}"),
        &["unknown field `unknown`"],
    );
    for source in [
        "fn bad() { val (left, right); }",
        "fn bad() { val (left, right) = ; }",
    ] {
        let file = analyze_source(source);
        assert!(!file.diagnostics().is_empty(), "{source}");
        assert!(file.clone().into_codegen().is_err(), "{source}");
    }
}
