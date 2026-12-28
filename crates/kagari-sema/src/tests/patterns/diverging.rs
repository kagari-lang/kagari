use super::{analyze_source, assert_pattern_diagnostics};
use kagari_hir::hir::{ids::BodyOwner, pattern::PatternKind};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use rstest::rstest;

#[rstest]
#[case::declared_tuple("enum E<T> { P((T, T)) }", "E::P((.., A)) | E::P((.., B))", "B")]
#[case::reversed_tuple("enum E<T> { P((T, T)) }", "E::P((.., B)) | E::P((.., A))", "A")]
#[case::declared_never("enum E { P(!) }", "E::P(A) | E::P(B)", "B")]
#[case::reversed_never("enum E { P(!) }", "E::P(B) | E::P(A)", "A")]
fn divergent_declared_payloads_reject_conflicts(
    #[case] header: &str,
    #[case] pattern: &str,
    #[case] wrong: &str,
) {
    let source =
        format!("struct A; struct B; {header} fn f() {{ match loop {{}} {{ {pattern} => (), }} }}");
    assert_pattern_diagnostics(&source, &[&format!("unit struct pattern `{wrong}`")]);
}

#[test]
fn declared_never_is_shared_only_at_the_same_projection() {
    let header = "struct A; struct B; struct Pair { val left: !, val right: ! } \
                  enum E { P(!, !), N { item: ! } }";
    let valid = format!(
        "{header} fn f(e: E) {{ match e {{ E::P(A, _) | E::P(_, B) | E::N {{ item: B }} => (), }} }}"
    );
    assert_pattern_diagnostics(&valid, &[]);
    let declaration = format!(
        "{header} fn f() {{ val ((Pair {{ left: self::A, .. }} | Pair {{ left: self::B, .. }}), _) = loop {{}}; }}"
    );
    assert_pattern_diagnostics(&declaration, &["unit struct pattern `self::B`"]);
    let named = format!(
        "{header} fn f(e: E) {{ match e {{ E::N {{ item: (_ | A) }} | E::N {{ item: B }} => (), }} }}"
    );
    assert_pattern_diagnostics(&named, &["unit struct pattern `B`"]);
}

#[test]
fn declared_tuple_rest_constrains_other_occurrences_of_the_same_parameter() {
    for (payload, pattern) in [
        ("((T, T), bool)", "E::P(((.., A), _), x) | E::P((_, _), x)"),
        ("((T, T), bool)", "E::P((_, _), x) | E::P(((.., A), _), x)"),
        ("Option<(T, T)>", "E::P(Some((.., A)), x) | E::P(None, x)"),
    ] {
        let source = format!(
            "struct A; enum E<T> {{ P({payload}, T) }} \
             fn f() {{ val ({pattern}) = loop {{}} else {{ return; }}; x }}"
        );
        let result = analyze_source(&source);
        assert!(
            result.diagnostics().is_empty(),
            "{source}: {:?}",
            result.diagnostics()
        );
        let facts = result.facts();
        let module = &facts.lowered.module;
        let body = module
            .function_body(module.headers.functions[0].id)
            .unwrap();
        let read = module.block(body).tail_expr().unwrap();
        let ty = facts.typed.type_table().expr_type(read).unwrap();
        assert!(
            matches!(ty.kind(), TyKind::Struct(a) if a.declaration.name() == Some("A")),
            "{pattern}: {ty:?}"
        );
    }
}

#[test]
fn divergent_alternatives_reject_distinct_owners_at_the_same_position() {
    for (pattern, wrong) in [
        ("_ | A | B", "B"),
        ("B | A | _", "A"),
        ("(_, _) | ((A | _), _) | (B, _)", "B"),
        ("(_, B) | (_, (_ | A))", "A"),
        ("Some(_) | Some(A) | Some(B)", "B"),
    ] {
        let source =
            format!("struct A; struct B; fn f() {{ match loop {{}} {{ ({pattern}) => (), }} }}");
        assert_pattern_diagnostics(&source, &[&format!("unit struct pattern `{wrong}`")]);
    }
    for (pattern, wrong) in [
        ("_ | self::A | self::B", "self::B"),
        ("self::B | _ | self::A", "self::A"),
    ] {
        let source = format!("struct A; struct B; fn f() {{ val ({pattern}) = loop {{}}; }}");
        assert_pattern_diagnostics(&source, &[&format!("unit struct pattern `{wrong}`")]);
    }
}

#[test]
fn divergent_wildcards_share_constructor_context_without_changing_the_input() {
    for pattern in ["_ | Tag", "Tag | _"] {
        let source =
            format!("value struct Tag<T>; fn f() {{ match loop {{}} {{ ({pattern}) => (), }} }}");
        let result = analyze_source(&source);
        assert!(
            result.diagnostics().is_empty(),
            "{source}: {:?}",
            result.diagnostics()
        );
        let facts = result.facts();
        let module = &facts.lowered.module;
        let owner = BodyOwner::Function(module.headers.functions[0].id);
        let table = facts.typed.type_table();
        let (input, _) = module
            .nodes
            .body_expression_sites(owner)
            .find(|(_, span)| &source[span.start..span.end] == "loop {}")
            .unwrap();
        assert!(table.expr_type(input).unwrap().is_never());
        let mut count = 0;
        for (id, _) in module.nodes.body_pattern_sites(owner) {
            let TyKind::ValueStruct(tag) = table.pattern_type(id).unwrap().kind() else {
                panic!("{pattern}: {:?}", table.pattern_type(id));
            };
            assert_eq!(tag.declaration.name(), Some("Tag"));
            assert_eq!(tag.arguments, [Ty::builtin(BuiltinType::Never)]);
            if let PatternKind::Name { local } = module.pattern(id).kind {
                assert!(table.local_type(local).is_none());
                assert_eq!(table.pattern_fields(id), Some([].as_slice()));
            }
            count += 1;
        }
        assert_eq!(count, 3);
    }
}

#[test]
fn divergent_payloads_share_constraints_by_parameter_and_tuple_slot() {
    let header = "struct A; struct B; enum E<T> { P(T), N { item: T } }";
    for pattern in [
        "E::P((.., A)) | E::N { item: (B, _) }",
        "E::N { item: (B, _) } | E::P((.., A))",
    ] {
        let source = format!("{header} fn f() {{ match loop {{}} {{ ({pattern}) => (), }} }}");
        assert_pattern_diagnostics(&source, &[]);
    }
    let source =
        format!("{header} fn f() {{ match loop {{}} {{ E::P(A) | E::N {{ item: B }} => (), }} }}");
    assert_pattern_diagnostics(&source, &["unit struct pattern `B`"]);
}

#[rstest]
#[case::rest_first("E::Q((.., _)) | E::P(D::V(_))")]
#[case::alias_first("E::P(D::V(_)) | E::Q((.., _))")]
fn divergent_tuple_rest_uses_the_full_shape_from_another_payload(#[case] pattern: &str) {
    let source = format!(
        "enum I<T> {{ V(T) }} type D = I<(i32, bool)>; enum E<T> {{ P(I<T>), Q(T) }} \
         fn f() {{ match loop {{}} {{ {pattern} => (), }} }}"
    );
    let result = analyze_source(&source);
    assert!(
        result.diagnostics().is_empty(),
        "{source}: {:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    let module = &facts.lowered.module;
    let owner = BodyOwner::Function(module.headers.functions[0].id);
    let (tuple, _) = module
        .nodes
        .body_pattern_sites(owner)
        .find(|(id, _)| matches!(module.pattern(*id).kind, PatternKind::Tuple(_)))
        .unwrap();
    let table = facts.typed.type_table();
    assert_eq!(table.pattern_slots(tuple), Some([1].as_slice()));
    assert_eq!(
        table.pattern_type(tuple),
        Some(&Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool)
        ]))
    );
    assert_pattern_diagnostics(
        &source.replace("(.., _)", "(_, _, .., _)"),
        &["tuple of 3 elements"],
    );
}

#[test]
fn divergent_generic_applications_fill_only_unconstrained_arguments() {
    let header = "enum E<T> { P(T) } type Flag = E<bool>; type Number = E<i32>; type Empty = E<!>;";
    for (pattern, wrong) in [
        ("_ | Flag::P(_) | Number::P(_)", "Number"),
        ("Number::P(_) | _ | Flag::P(_)", "Flag"),
        ("E::P(_) | Empty::P(_) | Flag::P(_)", "Flag"),
    ] {
        let source = format!("{header} fn f() {{ match loop {{}} {{ ({pattern}) => (), }} }}");
        assert_pattern_diagnostics(&source, &[&format!("enum variant `{wrong}::P`")]);
    }
    let record = "struct Cell<T> { val item: T } type Flag = Cell<bool>;";
    for (header, pattern) in [
        (header, "E::P(x) | Flag::P(x)"),
        (header, "Flag::P(x) | E::P(x)"),
        (record, "Cell { item: x } | Flag { item: x }"),
        (record, "Flag { item: x } | Cell { item: x }"),
    ] {
        let source = format!("{header} fn f() {{ match loop {{}} {{ ({pattern}) => x, }} }}");
        let result = analyze_source(&source);
        assert!(
            result.diagnostics().is_empty(),
            "{source}: {:?}",
            result.diagnostics()
        );
        let facts = result.facts();
        let module = &facts.lowered.module;
        let owner = BodyOwner::Function(module.headers.functions[0].id);
        let (read, _) = module
            .nodes
            .body_expression_sites(owner)
            .find(|(_, span)| &source[span.start..span.end] == "x")
            .unwrap();
        assert_eq!(
            facts.typed.type_table().expr_type(read),
            Some(Ty::builtin(BuiltinType::Bool))
        );
    }
}
