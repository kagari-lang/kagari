use crate::{
    db::SemanticDb,
    tests::{analyze_with_standard, with_standard_sources},
};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::sync::Arc;

#[test]
fn iterator_diagnostics_follow_callback_edits_without_assuming_a_projection() {
    let mut db = SemanticDb::default();
    let cancel = Default::default();
    for suffix in [
        "next().is_some()",
        "next().typo()",
        "for_each(visit)",
        "take(false)",
    ] {
        for callback in ["", "|n| true", "|n| n", ""] {
            let chain = format!("Vec::[1].iter().map({callback}).{suffix}");
            let source = Arc::new(SourceFile::new(
                "deferred.kgr",
                format!("fn visit(z: bool) {{}} fn main() {{ {chain}; }}"),
            ));
            let inputs = with_standard_sources(SourceSnapshot::single_file(source.clone()));
            let view = db.snapshot(inputs, &cancel).unwrap();
            let analysis = view.module(source.id()).unwrap().analyze(&cancel).unwrap();
            let mut errors = Vec::new();
            for diagnostic in analysis.diagnostics() {
                let span = diagnostic.span.unwrap();
                let site = &source.text()[span.start..span.end];
                errors.push(match &diagnostic.kind {
                    DiagnosticKind::CannotInferGenericArgument {
                        function_name,
                        parameter,
                    } if function_name == "map" && parameter == "U" => "map input",
                    DiagnosticKind::CallArityMismatch {
                        function_name,
                        expected: 1,
                        found: 0,
                    } if function_name == "map" => "map arity",
                    DiagnosticKind::UnknownName { name } if name == "typo" => "typo",
                    DiagnosticKind::ArgumentTypeMismatch {
                        function_name,
                        expected,
                        found,
                        ..
                    } if site == "visit"
                        && function_name == "for_each"
                        && expected == "fn(i32) -> ()"
                        && found == "fn(bool) -> ()" =>
                    {
                        "visit"
                    }
                    DiagnosticKind::ArgumentTypeMismatch {
                        function_name,
                        expected,
                        found,
                        ..
                    } if site == "false"
                        && function_name == "take"
                        && expected == "u64"
                        && found == "bool" =>
                    {
                        "limit"
                    }
                    other => panic!("{chain}: unexpected {other:?}"),
                });
            }
            let mut expected = Vec::new();
            if callback.is_empty() {
                expected.extend(["map input", "map arity"]);
            }
            match suffix {
                "next().typo()" => expected.push("typo"),
                "take(false)" => expected.push("limit"),
                "for_each(visit)" if callback == "|n| n" => expected.push("visit"),
                "next().is_some()" => {
                    let facts = analysis.facts();
                    let module = &facts.lowered.module;
                    let (call, _) = module
                        .nodes
                        .expressions()
                        .find(|(id, expr)| {
                            let span = module.expr_span(*id);
                            matches!(expr.kind, ExprKind::Call { .. })
                                && source.text()[span.start..span.end] == chain
                        })
                        .unwrap();
                    let table = &facts.typed.type_table;
                    assert_eq!(table.expr_type(call), Some(Ty::builtin(BuiltinType::Bool)));
                    assert_eq!(table.call_resolution(call).is_some(), !callback.is_empty());
                    assert_eq!(table.method_template(call).is_some(), callback.is_empty());
                }
                _ => {}
            }
            assert_eq!(errors, expected, "{chain}");
            assert_eq!(
                analysis.clone().into_codegen().is_ok(),
                expected.is_empty(),
                "{chain}"
            );
        }
    }
}

#[test]
fn deferred_input_does_not_hide_known_signature_errors() {
    for (receiver, suffix) in [
        ("Vec::[1].iter().map()", "for_each(check)"),
        ("Vec::[1].iter().map().next()", "is_some(false)"),
        ("Some(Vec::[1].iter().map().next())", "is_some(false)"),
        ("Some(Vec::[1].iter().map().next())", "unwrap_or(false)"),
    ] {
        let source = SourceFile::new(
            "signature.kgr",
            format!("fn check(z: bool) -> bool {{ z }} fn main() {{ {receiver}.{suffix}; }}"),
        );
        let analysis = analyze_with_standard(&source).unwrap();

        let mut independent = Vec::new();
        for diagnostic in analysis.diagnostics() {
            match &diagnostic.kind {
                DiagnosticKind::CannotInferGenericArgument { function_name, .. }
                | DiagnosticKind::CallArityMismatch { function_name, .. }
                    if function_name == "map" => {}
                DiagnosticKind::ArgumentTypeMismatch {
                    function_name,
                    found,
                    ..
                } if function_name == "for_each" && found == "fn(bool) -> bool" => {
                    independent.push("for_each(check)");
                }
                DiagnosticKind::CallArityMismatch {
                    function_name,
                    expected: 0,
                    found: 1,
                } if function_name == "is_some" => independent.push("is_some(false)"),
                DiagnosticKind::ArgumentTypeMismatch {
                    function_name,
                    expected,
                    found,
                    ..
                } if function_name == "unwrap_or"
                    && expected.starts_with("Option<")
                    && found == "bool" =>
                {
                    independent.push("unwrap_or(false)");
                }
                other => panic!("{receiver}.{suffix}: unexpected {other:?}"),
            }
        }
        assert_eq!(independent, [suffix], "{receiver}.{suffix}");
        if suffix == "unwrap_or(false)" {
            let facts = analysis.facts();
            let module = &facts.lowered.module;
            let call_type = |text: &str| {
                module
                    .nodes
                    .expressions()
                    .find_map(|(id, expr)| {
                        let span = module.expr_span(id);
                        (matches!(expr.kind, ExprKind::Call { .. })
                            && &source.text()[span.start..span.end] == text)
                            .then(|| facts.typed.type_table.expr_type(id).unwrap())
                    })
                    .unwrap()
            };
            let output = call_type(&format!("{receiver}.{suffix}"));
            assert!(!output.contains_parameter());
            assert_eq!(output, call_type("Vec::[1].iter().map().next()"));
        }
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn partial_receiver_does_not_supply_specialization_or_extra_bounds() {
    for declaration in [
        "impl Box<i32> { fn pick(self) -> bool { true } }",
        "impl<T> Box<T> { fn pick(self) -> bool where T: Ord { true } }",
    ] {
        for callback in ["", "|n| n"] {
            let source = SourceFile::new(
                "partial-pick.kgr",
                format!(
                    "struct Box<T> {{ val x: Option<T> }} {declaration} fn main() {{ val b = Box {{ x: Vec::[1].iter().map({callback}).next() }}; val n: i32 = b.pick(); }}"
                ),
            );
            let analysis = analyze_with_standard(&source).unwrap();
            let facts = analysis.facts();
            let module = &facts.lowered.module;
            let (call, _) = module
                .nodes
                .expressions()
                .find(|(id, expr)| {
                    let span = module.expr_span(*id);
                    matches!(expr.kind, ExprKind::Call { .. })
                        && &source.text()[span.start..span.end] == "b.pick()"
                })
                .unwrap();
            let table = &facts.typed.type_table;
            let result = table.expr_type(call).unwrap();
            for diagnostic in analysis.diagnostics() {
                match &diagnostic.kind {
                    DiagnosticKind::CannotInferGenericArgument { function_name, .. }
                    | DiagnosticKind::CallArityMismatch { function_name, .. }
                        if function_name == "map" && callback.is_empty() => {}
                    DiagnosticKind::AssignmentTypeMismatch { expected, found }
                        if !callback.is_empty() && expected == "i32" && found == "bool" => {}
                    other => panic!("{declaration} / {callback}: unexpected {other:?}"),
                }
            }
            assert_eq!(
                analysis.diagnostics().len(),
                if callback.is_empty() { 2 } else { 1 }
            );
            assert_eq!(table.call_resolution(call).is_some(), !callback.is_empty());
            assert!(table.method_template(call).is_none());
            assert_eq!(
                result == Ty::builtin(BuiltinType::Bool),
                !callback.is_empty()
            );
            assert!(analysis.into_codegen().is_err());
        }
    }
}

#[test]
fn partial_methods_check_independent_inputs_without_selecting_a_target() {
    let text = include_str!("../../../../tests/fixtures/analysis/deferred-methods.kgr");
    let source = SourceFile::new("deferred-methods.kgr", text);
    let analysis = analyze_with_standard(&source).unwrap();
    let mut errors = Vec::new();
    for diagnostic in analysis.diagnostics() {
        let span = diagnostic.span.unwrap();
        let site = &text[span.start..span.end];
        errors.push(match &diagnostic.kind {
            DiagnosticKind::CannotInferGenericArgument {
                function_name,
                parameter,
            } if function_name == "Box" && parameter == "T" => "receiver",
            DiagnosticKind::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } if site == "b.pick" && trait_name == "Ord" => type_name.as_str(),
            DiagnosticKind::ArgumentTypeMismatch {
                function_name,
                parameter_name,
                expected,
                found,
                ..
            } if found == "bool" => match (
                function_name.as_str(),
                parameter_name.as_str(),
                expected.as_str(),
                site,
            ) {
                ("pick", "n", "i32", "false") => "pick n",
                ("pick", "a", "f64", "true") => "explicit a",
                ("inspect", "n", "i32", "false") => "inspect n",
                other => panic!("unexpected mismatch {other:?}"),
            },
            DiagnosticKind::CallArityMismatch {
                function_name,
                expected: 2,
                found: 1,
            } if function_name == "pick" => "arity",
            DiagnosticKind::InvalidCallTarget { type_name }
                if site == "b.special" && type_name == "expected 1 type arguments, found 2" =>
            {
                "special arity"
            }
            DiagnosticKind::UnknownName { name } if name == "typo" => "typo",
            DiagnosticKind::AmbiguousMethod { name }
                if name == "choose" && site == "concrete.choose" =>
            {
                "ambiguous"
            }
            other => panic!("{site}: unexpected {other:?}"),
        });
    }
    assert_eq!(
        errors,
        [
            "receiver",
            "f32",
            "pick n",
            "f64",
            "explicit a",
            "arity",
            "special arity",
            "inspect n",
            "typo",
            "ambiguous"
        ]
    );

    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let table = &facts.typed.type_table;
    let mut inspected = Vec::new();
    for (id, expr) in module.nodes.expressions() {
        let ExprKind::Call { callee, .. } = expr.kind else {
            continue;
        };
        let span = module.expr_span(id);
        let site = &text[span.start..span.end];
        let selected = site == "concrete.inspect(1)";
        assert_eq!(table.call_resolution(id).is_some(), selected, "{site}");
        if let ExprKind::Field {
            receiver,
            name: "inspect",
        } = module.expr(callee).kind
        {
            let result = table.expr_type(id).unwrap();
            assert_eq!(Some(result.clone()), table.expr_type(receiver), "{site}");
            assert_eq!(result.has_error(), !selected, "{site}");
            assert!(!result.contains_parameter());
            inspected.push(site);
        } else if site != "b.typo()" {
            assert_eq!(table.expr_type(id), Some(Ty::error()), "{site}");
        }
    }
    assert_eq!(inspected, ["b.inspect(false)", "concrete.inspect(1)"]);
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn partial_trait_lookup_defers_only_competing_receiver_shapes() {
    let text = include_str!("../../../../tests/fixtures/analysis/deferred-traits.kgr");
    let source = SourceFile::new("deferred-traits.kgr", text);
    let analysis = analyze_with_standard(&source).unwrap();
    let errors = analysis.diagnostics();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(matches!(
        &errors[0].kind,
        DiagnosticKind::CannotInferGenericArgument { function_name, parameter }
            if function_name == "Container" && parameter == "T"
    ));
    assert!(matches!(
        &errors[1].kind,
        DiagnosticKind::ArgumentTypeMismatch { function_name, expected, found, .. }
            if function_name == "stable" && expected == "i32" && found == "bool"
    ));

    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let table = &facts.typed.type_table;
    let mut calls = Vec::new();
    for (id, expr) in module.nodes.expressions() {
        if !matches!(expr.kind, ExprKind::Call { .. }) {
            continue;
        }
        let span = module.expr_span(id);
        let site = &text[span.start..span.end];
        assert!(table.call_resolution(id).is_none(), "{site}");
        calls.push((site, table.expr_type(id).unwrap()));
    }
    assert_eq!(
        calls,
        [
            ("c.review(1)", Ty::error()),
            ("c.inspect()", Ty::error()),
            ("c.exclusive()", Ty::error()),
            ("c.stable(false)", Ty::builtin(BuiltinType::Bool)),
        ]
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn partial_receiver_keeps_independent_method_bound_errors() {
    for seed in ["1", "1.0f32"] {
        let source = SourceFile::new(
            "partial-bounds.kgr",
            format!(
                "struct Pair<T, U> {{ val x: Option<T>, val y: U }} impl<T, U> Pair<T, U> {{ fn ordered(self) where U: Ord {{}} }} fn main() {{ Pair {{ x: Vec::[1].iter().map().next(), y: {seed} }}.ordered(); }}"
            ),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        let mut violations = 0;
        for diagnostic in analysis.diagnostics() {
            match &diagnostic.kind {
                DiagnosticKind::CannotInferGenericArgument { function_name, .. }
                | DiagnosticKind::CallArityMismatch { function_name, .. }
                    if function_name == "map" => {}
                DiagnosticKind::GenericBoundNotSatisfied {
                    type_name,
                    trait_name,
                } if type_name == "f32" && trait_name == "Ord" => violations += 1,
                other => panic!("{seed}: unexpected {other:?}"),
            }
        }
        assert_eq!(violations, usize::from(seed == "1.0f32"));
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn nested_collection_key_requires_evidence_before_reporting_a_bound_failure() {
    for arguments in ["", "::<i32, bool>", "::<f32, bool>"] {
        let source = SourceFile::new(
            "nested-key.kgr",
            format!(
                "use std::collections::HashMap; fn main() {{ Vec::[HashMap::new{arguments}()]; }}"
            ),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        let mut missing = Vec::new();
        let mut bounds = Vec::new();
        for diagnostic in analysis.diagnostics() {
            match &diagnostic.kind {
                DiagnosticKind::CannotInferGenericArgument {
                    function_name,
                    parameter,
                } if function_name == "new" => missing.push(parameter.as_str()),
                DiagnosticKind::GenericBoundNotSatisfied {
                    type_name,
                    trait_name,
                } if type_name == "f32" => bounds.push(trait_name.as_str()),
                other => panic!("{arguments}: unexpected {other:?}"),
            }
        }
        bounds.sort_unstable();
        bounds.dedup();
        match arguments {
            "" => {
                assert_eq!(missing, ["K", "V"]);
                assert!(bounds.is_empty());
            }
            "::<f32, bool>" => {
                assert!(missing.is_empty());
                assert_eq!(bounds, ["Eq", "Hash"]);
            }
            _ => assert!(analysis.diagnostics().is_empty()),
        }
        assert_eq!(
            analysis.into_codegen().is_ok(),
            arguments == "::<i32, bool>"
        );
    }
}

#[test]
fn receiver_holes_report_once_without_hiding_fresh_method_binders() {
    for method in ["", ".map()"] {
        let source = SourceFile::new(
            "receiver.kgr",
            format!("fn main() {{ Ok(7).err(){method}.is_some(); }}"),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        let mut holes = Vec::new();
        let mut arity = 0;
        for diagnostic in analysis.diagnostics() {
            match &diagnostic.kind {
                DiagnosticKind::CannotInferGenericArgument {
                    function_name,
                    parameter,
                } => {
                    let span = diagnostic.span.unwrap();
                    holes.push((
                        &source.text()[span.start..span.end],
                        function_name.as_str(),
                        parameter.as_str(),
                    ));
                }
                DiagnosticKind::CallArityMismatch {
                    function_name,
                    expected: 1,
                    found: 0,
                } if function_name == "map" => arity += 1,
                other => panic!("{method}: unexpected {other:?}"),
            }
        }
        let mut expected = vec![("Ok", "Result::Ok", "E")];
        if !method.is_empty() {
            expected.push(("Ok(7).err().map", "map", "U"));
        }
        assert_eq!(holes, expected);
        assert_eq!(arity, usize::from(!method.is_empty()));
        let facts = analysis.facts();
        let module = &facts.lowered.module;
        let (call, _) = module
            .nodes
            .expressions()
            .find(|(id, expr)| {
                let span = module.expr_span(*id);
                matches!(expr.kind, ExprKind::Call { .. })
                    && source.text()[span.start..span.end].ends_with(".is_some()")
            })
            .unwrap();
        assert_eq!(
            facts.typed.type_table.expr_type(call),
            Some(Ty::builtin(BuiltinType::Bool))
        );
        assert!(analysis.into_codegen().is_err());
    }
}
