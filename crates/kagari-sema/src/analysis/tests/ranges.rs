use crate::tests::analyze_with_standard;
use kagari_hir::hir::{expr::ExprKind, stmt::StmtKind};
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use kagari_types::{
    language::binding,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn range_values_bind_core_fields_and_only_coerce_to_supplied_targets() {
    let text = include_str!("../../../tests/fixtures/analysis/ranges.kgr");
    let analysis = analyze_with_standard(&SourceFile::new("ranges.kgr", text)).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let table = &facts.typed.type_table;
    let find = |source: &str| {
        module
            .nodes
            .expressions()
            .find_map(|(id, _)| {
                let span = module.expr_span(id);
                (&text[span.start..span.end] == source).then_some(id)
            })
            .unwrap_or_else(|| panic!("missing expression: {source}"))
    };
    for (source, kind, names) in [
        ("\"a\"..\"b\"", RangeKind::Exclusive, &["start", "end"][..]),
        ("'a'..='z'", RangeKind::Inclusive, &["start", "end"]),
        ("b..", RangeKind::From, &["start"]),
        ("..[b]", RangeKind::To, &["end"]),
        ("..=2.5", RangeKind::ToInclusive, &["end"]),
        ("..", RangeKind::Full, &[]),
    ] {
        let id = find(source);
        let init = table.struct_init(id).unwrap();
        assert_eq!(init.structure, binding::range_declaration(kind));
        assert!(init.base_fields.is_empty());
        let ty = table.expr_type(id).unwrap();
        let TyKind::ValueStruct(nominal) = ty.kind() else {
            panic!("{ty:?}")
        };
        assert_eq!(nominal.declaration, init.structure);
        assert_eq!(nominal.arguments.len(), usize::from(!names.is_empty()));
        assert_eq!(init.fields.len(), names.len());
        for (field, name) in init.fields.iter().zip(names) {
            let field = field.as_ref().unwrap();
            assert_eq!(field.parent(), Some(&init.structure));
            assert_eq!(field.name(), Some(*name));
        }
    }
    let ty = |source| table.expr_type(find(source)).unwrap();
    assert_eq!(ty(".."), ty("core::ops::RangeFull {}"));
    for source in ["1..4", "1..4u8", "1u8..4", "value..1", "1..value"] {
        let TyKind::ValueStruct(range) = ty(source).into_kind() else {
            panic!()
        };
        assert_eq!(range.arguments, [Ty::builtin(BuiltinType::U8)]);
    }
    let TyKind::ValueStruct(defaults) = ty("2..5").into_kind() else {
        panic!()
    };
    assert_eq!(defaults.arguments, [Ty::builtin(BuiltinType::I32)]);
    let TyKind::ValueStruct(loop_range) = ty("0..=1").into_kind() else {
        panic!()
    };
    assert_eq!(loop_range.arguments, [Ty::builtin(BuiltinType::U64)]);
    for source in ["None..Some(2u8)", "Some(2u8)..None"] {
        let TyKind::ValueStruct(range) = ty(source).into_kind() else {
            panic!()
        };
        assert_eq!(
            range.arguments,
            [binding::option(Ty::builtin(BuiltinType::U8))]
        );
    }
    for (source, conversions) in [
        ("v..b", [false, true]),
        ("b..b", [true, true]),
        ("b..v", [true, false]),
        ("v..v", [false, false]),
        ("a..b", [true, true]),
    ] {
        let id = find(source);
        let ExprKind::Range {
            start: Some(start),
            end: Some(end),
            ..
        } = module.expr(id).kind
        else {
            panic!()
        };
        assert_eq!(
            [start, end].map(|id| table.interface_coercion(id).is_some()),
            conversions
        );
        assert_eq!(ty(source), ty("Span<Read> { start: v, end: b }"));
    }
    assert_eq!(ty("Span<_> { start: v, end: v }"), ty("v..v"));
    assert_eq!(ty("3u8..4u8"), ty("1..4"));
    assert_eq!(ty("7..8"), ty("1..4"));
    assert_eq!(ty("None..None"), ty("Some(v)..Some(v)"));
    assert_eq!(ty("item"), ty("v"));
    assert!(table.call_resolution(find("item.read()")).is_some());
    let ExprKind::StructInit { fields, .. } = module.expr(find("Span { start: v, end: b }")).kind
    else {
        panic!()
    };
    assert!(
        fields
            .iter()
            .map(|field| table.interface_coercion(field.value).is_some())
            .eq([false, true])
    );
    assert_eq!(ty("(b, 3u8)..(v, 4)"), ty("(v, 1u8)..(b, 2)"));
    let ExprKind::Tuple(members) = module.expr(find("(b, v)")).kind else {
        panic!()
    };
    assert!(
        members
            .iter()
            .map(|id| table.interface_coercion(id).is_some())
            .eq([true, false])
    );
    for (source, converts) in [("(v, 1u8)..(b, 2)", true), ("(v, 1)..(v, 2)", false)] {
        let ExprKind::Range { end: Some(end), .. } = module.expr(find(source)).kind else {
            panic!()
        };
        let ExprKind::Tuple(members) = module.expr(end).kind else {
            panic!()
        };
        let view = members.iter().next().unwrap();
        assert_eq!(table.interface_coercion(view).is_some(), converts);
        let TyKind::ValueStruct(range) = ty(source).into_kind() else {
            panic!()
        };
        assert_eq!(
            range.arguments,
            [Ty::tuple(vec![ty("v"), Ty::builtin(BuiltinType::U8)])]
        );
    }
    let mut contextual_calls = 0;
    for (id, expr) in module.nodes.expressions() {
        let span = module.expr_span(id);
        let call = match (expr.kind, &text[span.start..span.end]) {
            (ExprKind::Range { end: Some(end), .. }, "b..(..).end_bound()") => end,
            (
                ExprKind::Range {
                    start: Some(start), ..
                },
                "(..).end_bound()..b",
            ) => start,
            (
                ExprKind::StructInit { fields, .. },
                "Span { start: (..).end_bound(), end: b }"
                | "Span { end: b, start: (..).end_bound() }",
            ) => {
                fields
                    .iter()
                    .find(|field| field.name == "start")
                    .unwrap()
                    .value
            }
            _ => continue,
        };
        contextual_calls += 1;
        let TyKind::ValueStruct(range) = table.expr_type(id).unwrap().into_kind() else {
            panic!()
        };
        let bound = table.expr_type(call).unwrap();
        assert!(table.call_resolution(call).is_some());
        assert_eq!(range.single_argument(), Some(&bound));
        assert!(
            matches!(bound.kind(), TyKind::Enum(ty) if ty.declaration == binding::bound_declaration() && ty.arguments == [Ty::builtin(BuiltinType::U8)])
        );
    }
    assert_eq!(contextual_calls, 6);
    for source in ["stop()..1u8", "1u8..stop()", "stop().."] {
        assert!(ty(source).is_never());
    }
    assert!(analysis.into_codegen().is_ok());
}

#[test]
fn range_mismatches_and_traversal_requirements_are_distinct() {
    let text = include_str!("../../../tests/fixtures/analysis/range_errors.kgr");
    let analysis = analyze_with_standard(&SourceFile::new("range_errors.kgr", text)).unwrap();
    let diagnostics = analysis.diagnostics();
    let mut mismatches = Vec::new();
    let mut invalid_loops = Vec::new();
    let mut failed_bounds = Vec::new();
    let mut unresolved = Vec::new();

    for diagnostic in diagnostics {
        let span = diagnostic.span.unwrap();
        let source = &text[span.start..span.end];
        match &diagnostic.kind {
            DiagnosticKind::AssignmentTypeMismatch { .. } => mismatches.push(source),
            DiagnosticKind::InvalidForIterable { .. } => invalid_loops.push(source),
            DiagnosticKind::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } => {
                failed_bounds.push((source, type_name.as_str(), trait_name.as_str()));
            }
            DiagnosticKind::UnknownName { name } if name == "end_bound" => unresolved.push(source),
            DiagnosticKind::UnknownTypeAnnotation { type_name }
                if type_name.starts_with("Range<") =>
            {
                unresolved.push(source);
            }
            _ => panic!("{diagnostics:?}"),
        }
    }
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let conversions: Vec<_> = module
        .nodes
        .expressions()
        .filter_map(|(id, _)| {
            facts.typed.type_table.interface_coercion(id)?;
            let span = module.expr_span(id);
            Some((span.start, &text[span.start..span.end]))
        })
        .collect();
    assert!(
        conversions.is_empty(),
        "unexpected interface conversions: {conversions:?}; mismatches: {mismatches:?}"
    );
    assert_eq!(
        mismatches,
        [
            "b", "v", "2u32", "1i32", "true", "1..=2", "b", "b", "v", "(b, 2u8)", "(v, 1u8)", "b",
            "v", "b", "b", "(b, 2u8)", "(v, b)", "b", "b"
        ]
    );
    for prefix in ["(v..v, Range { start: v, end: ", "(v..v, v.."] {
        let start = text.find(prefix).unwrap() + prefix.len();
        assert!(diagnostics.iter().any(|error| {
            error.span.is_some_and(|span| span.start == start && span.end == start + 1)
                && matches!(&error.kind, DiagnosticKind::AssignmentTypeMismatch { expected, found }
                    if expected == "Read" && found == "B")
        }), "{diagnostics:?}");
    }
    assert_eq!(invalid_loops, ["'a'..='z'", "1.."]);
    assert_eq!(failed_bounds, [("Readers<_>", "u8", "Read")]);
    // Inconsistent endpoints cannot solve either a top-level or a nested hole.
    assert_eq!(
        unresolved,
        [
            "(..).end_bound",
            "Range<_>",
            "Range<(_, u8)>",
            "Range<(_, u8)>"
        ]
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn missing_inclusive_end_does_not_capture_the_for_body() {
    for (separator, missing) in [("", true), ("{ 2i32 } ", false)] {
        let text = format!(
            "fn consume(i: i32) {{}} fn f() {{ for i in 0i32..= {separator}{{ consume(i); }} }}"
        );
        let analysis = analyze_with_standard(&SourceFile::new("loop.kgr", &text)).unwrap();
        let diagnostics = analysis.diagnostics();
        let brace = text.find("{ consume").unwrap();
        if missing {
            assert!(
                matches!(diagnostics, [error] if error.kind == DiagnosticKind::ExpectedExpression && error.span.unwrap().start == brace),
                "{diagnostics:?}"
            );
        } else {
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
        }
        let facts = analysis.facts();
        let module = &facts.lowered.module;
        let table = &facts.typed.type_table;
        let (iterable, body) = module
            .nodes
            .expressions()
            .find_map(|(_, expr)| match expr.kind {
                ExprKind::For { iterable, body, .. } => Some((iterable, body)),
                _ => None,
            })
            .unwrap();
        let ExprKind::Range {
            start: Some(start),
            end: Some(end),
            inclusive: true,
        } = module.expr(iterable).kind
        else {
            panic!()
        };
        assert_eq!(table.expr_type(start), Some(Ty::builtin(BuiltinType::I32)));
        assert_eq!(matches!(module.expr(end).kind, ExprKind::Missing), missing);
        assert_eq!(table.struct_init(iterable).is_none(), missing);
        assert_eq!(table.iteration(iterable).is_none(), missing);
        if missing {
            let span = module.expr_span(end);
            assert_eq!((span.start, span.end), (brace, brace));
            assert_eq!(
                module.expr_span(iterable).end,
                text.find("..=").unwrap() + 3
            );
        }
        assert_eq!(module.block_span(body).start, brace);
        let statement = module.block(body).statements().next().unwrap();
        let StmtKind::Expr(call) = module.stmt(statement).kind else {
            panic!()
        };
        assert!(table.call_resolution(call).is_some());
        let ExprKind::Call { args, .. } = module.expr(call).kind else {
            panic!()
        };
        assert_eq!(
            table.expr_type(args.iter().next().unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
        );
    }
}

#[test]
fn missing_range_ends_keep_the_insertion_point_but_no_initializer() {
    let text = "fn broken() { val a = 1u8..=; val b = ..=; val c = 2u8..; }";
    let analysis = analyze_with_standard(&SourceFile::new("missing.kgr", text)).unwrap();
    let diagnostics = analysis.diagnostics();
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let table = &facts.typed.type_table;
    let mut ranges = module.nodes.expressions().filter_map(|(id, expr)| {
        let ExprKind::Range {
            start,
            end,
            inclusive,
        } = expr.kind
        else {
            return None;
        };
        Some((id, start, end, inclusive))
    });
    for (index, (offset, _)) in text.match_indices("..=;").enumerate() {
        let (id, start, Some(end), true) = ranges.next().unwrap() else {
            panic!()
        };
        assert_eq!(
            start.map(|start| table.expr_type(start).unwrap()),
            (index == 0).then(|| Ty::builtin(BuiltinType::U8))
        );
        assert!(matches!(module.expr(end).kind, ExprKind::Missing));
        let span = module.expr_span(end);
        assert_eq!((span.start, span.end), (offset + 3, offset + 3));
        assert!(
            diagnostics
                .iter()
                .any(|error| error.kind == DiagnosticKind::ExpectedExpression
                    && error.span.unwrap().start == span.start)
        );
        assert!(table.struct_init(id).is_none());
    }
    let (id, Some(_), None, false) = ranges.next().unwrap() else {
        panic!()
    };
    assert_eq!(
        table.struct_init(id).unwrap().structure,
        binding::range_declaration(RangeKind::From)
    );
    assert!(ranges.next().is_none());
}
