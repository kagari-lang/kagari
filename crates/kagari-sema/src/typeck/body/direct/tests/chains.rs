use super::*;
use kagari_hir::hir::ids::ExprId;
use kagari_syntax::parser::ParseLimits;
use rstest::rstest;

const LINKS: usize = 132;
const NODE: &str = include_str!("../../../../../tests/fixtures/typeck/chain-node.kgr");

fn check(text: &str, route: Route, valid: bool) -> (AnalysisResult<AnalyzedModule>, ExprId) {
    let source = Arc::new(SourceFile::new("chain.kgr", text.to_owned()));
    let run = |forced, expected| {
        // Admit the complete syntax tree without changing Sema's nesting budget.
        let mut db = SemanticDb::default();
        db.set_parse_limits(ParseLimits {
            max_nesting: 512,
            max_tree_depth: 512,
            ..Default::default()
        });
        let (analysis, routes) = observe(
            Probe {
                forced,
                ..Probe::default()
            },
            || analyze_with_db(&mut db, &source, &CancellationToken::default()).unwrap(),
        );
        assert!(
            routes.iter().any(|(n, r)| n == "chain" && *r == expected),
            "expected {expected:?}, got {routes:?}: {:?}",
            analysis.diagnostics()
        );
        let module = &analysis.facts().lowered.module;
        let function = module
            .headers
            .functions
            .iter()
            .find(|f| f.name == "chain")
            .unwrap();
        let block = module.function_body(function.id).unwrap();
        let tail = module
            .block(block)
            .tail_expr()
            .unwrap_or_else(|| panic!("missing chain tail: {:?}", analysis.diagnostics()));
        let owner = BodyOwner::Function(function.id);
        (analysis, owner, tail)
    };
    let (direct, owner, tail) = run(false, route);
    let (forced, other, _) = run(true, Route::Forced);
    assert_eq!(direct.diagnostics(), forced.diagnostics());
    assert_eq!(
        direct.diagnostics().is_empty(),
        valid,
        "{:?}",
        direct.diagnostics()
    );
    let body = direct.facts().typed.type_table().body(owner).unwrap();
    assert_eq!(body.is_valid(), valid);
    assert_eq!(Some(body), forced.facts().typed.type_table().body(other));
    (direct, tail)
}

#[rstest]
#[case::binary(format!("1{}", " + 2".repeat(LINKS)), Route::Direct)]
#[case::late_context(format!("val x = 1; x{}", " + 2".repeat(LINKS)), Route::Fallback)]
#[case::then_to_else(
    format!(
        "val x = if flag {{ 1i64 }} {}else {{ 3{} }}; x",
        "else if flag { 2 } ".repeat(LINKS),
        " + 4".repeat(LINKS),
    ),
    Route::Direct,
)]
fn flat_chains_keep_numeric_context(#[case] body: String, #[case] route: Route) {
    let text = format!("fn chain(flag: bool) -> i64 {{ {body} }}");
    let (analysis, tail) = check(&text, route, true);
    let facts = analysis.facts();
    let table = facts.typed.type_table();
    let mut binary = 0;
    let mut branches = 0;
    for (id, expr) in facts.lowered.module.nodes.expressions() {
        match expr.kind {
            ExprKind::Binary { .. } => binary += 1,
            ExprKind::If { .. } => branches += 1,
            ExprKind::Literal(_) => (),
            _ => continue,
        }
        assert_eq!(table.expr_type(id), Some(Ty::builtin(BuiltinType::I64)));
    }
    assert_eq!(binary, LINKS);
    assert_eq!(branches, body.matches("if flag").count());
    assert_eq!(table.expr_type(tail), Some(Ty::builtin(BuiltinType::I64)));
}

#[rstest]
#[case::field(".next", LINKS)]
#[case::call("()", LINKS)]
#[case::callable_field(".next()", LINKS / 2)]
#[case::method(".hop(1)", LINKS)]
#[case::index("[0]", LINKS)]
#[case::mixed(".next.hop(1)()[0]", LINKS / 4)]
fn flat_postfix_chains_keep_intermediate_selections(#[case] suffix: &str, #[case] count: usize) {
    let text = format!(
        "{NODE}\nfn chain(x: Node) -> Node {{ x{} }}",
        suffix.repeat(count)
    );
    let (analysis, tail) = check(&text, Route::Direct, true);
    let facts = analysis.facts();
    let table = facts.typed.type_table();
    let node = table.expr_type(tail).unwrap();
    assert!(matches!(node.kind(), TyKind::Struct(ty) if ty.declaration.name() == Some("Node")));
    let assert_protocol = |id, receiver, protocol| {
        let call = table.call_resolution(id).unwrap();
        assert_eq!(call.receiver, Some(receiver));
        let CallTarget::TraitMethod { interface, .. } = call.target else {
            panic!(
                "expected a checked {protocol:?} call, got {:?}",
                call.target
            );
        };
        assert_eq!(
            Protocol::from_definition(&interface.declaration),
            Some(protocol)
        );
    };
    let mut links = 0;
    for (id, expr) in facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter(|(id, _)| id.owner() == tail.owner())
    {
        match expr.kind {
            ExprKind::Field { name: "next", .. } => (),
            ExprKind::Index { receiver, index } => {
                assert_eq!(table.expr_type(index), Some(Ty::builtin(BuiltinType::U64)));
                assert_protocol(id, receiver, Protocol::Index);
            }
            ExprKind::Call { callee, args, .. } => {
                if let ExprKind::Field {
                    name: "hop",
                    receiver,
                } = facts.lowered.module.expr(callee).kind
                {
                    let call = table.call_resolution(id).unwrap();
                    assert_eq!(call.receiver, Some(receiver));
                    assert!(matches!(call.target, CallTarget::Function(_)));
                    assert_eq!(
                        table.expr_type(args.iter().next().unwrap()),
                        Some(Ty::builtin(BuiltinType::I64))
                    );
                } else {
                    assert_protocol(id, callee, Protocol::Fn);
                }
            }
            _ => continue,
        }
        links += 1;
        assert_eq!(table.expr_type(id).as_ref(), Some(&node));
    }
    assert_eq!(links, LINKS);
}

#[test]
fn field_chain_stops_propagating_a_rejected_type_application() {
    let mut text = String::new();
    for i in 0..14 {
        text.push_str(&format!(
            "struct N{i}<T> {{ val next: N{}<(T, T)> }}\n",
            i + 1
        ));
    }
    text.push_str("struct N14<T> { val leaf: i32 }\n");
    text.push_str(&format!(
        "fn chain(x: N0<i32>) -> i32 {{ x{} }}",
        ".next".repeat(14)
    ));
    let (analysis, tail) = check(&text, Route::Direct, false);
    // A second .next must not double an already over-budget argument or
    // render its entire expansion in a cascading return-type diagnostic.
    assert_eq!(analysis.diagnostics().len(), 1);
    let error = &analysis.diagnostics()[0];
    assert!(matches!(
        error.kind,
        DiagnosticKind::CompileLimitExceeded { .. }
    ));
    let span = error.span.unwrap();
    assert_eq!(
        &text[span.start..span.end],
        format!("x{}", ".next".repeat(12))
    );
    assert!(
        analysis
            .facts()
            .typed
            .type_table()
            .expr_type(tail)
            .unwrap()
            .is_unresolved()
    );
}

#[rstest]
#[case::unary("!", "")]
#[case::argument("id(", ")")]
fn true_nesting_allows_32_expressions_and_rejects_the_33rd_at_its_span(
    #[case] open: &str,
    #[case] close: &str,
) {
    for depth in [32, 33] {
        let text = format!(
            "fn id(x: bool) -> bool {{ x }} fn chain() -> bool {{ {}true{} }}",
            open.repeat(depth - 1),
            close.repeat(depth - 1)
        );
        let (analysis, tail) = check(&text, Route::Direct, depth == 32);
        if depth == 32 {
            assert_eq!(
                analysis.facts().typed.type_table().expr_type(tail),
                Some(Ty::builtin(BuiltinType::Bool))
            );
        } else {
            let [error] = analysis.diagnostics() else {
                panic!("{:?}", analysis.diagnostics())
            };
            assert!(matches!(
                error.kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "expression inference depth",
                    limit: 32
                }
            ));
            let span = error.span.unwrap();
            assert_eq!(&text[span.start..span.end], "true");
        }
    }
}

#[test]
fn contextual_overflow_points_to_the_inner_literal_not_the_whole_chain() {
    let text = format!("fn chain() -> i8 {{ 1 + 128{} }}", " + 0i8".repeat(LINKS));
    let (analysis, _) = check(&text, Route::Direct, false);
    let [error] = analysis.diagnostics() else {
        panic!("{:?}", analysis.diagnostics())
    };
    assert!(matches!(error.kind, DiagnosticKind::InvalidLiteral { .. }));
    let span = error.span.unwrap();
    assert_eq!(&text[span.start..span.end], "128");
}

#[rstest]
#[case::skip_and("flag && stop()", " && flag", BuiltinType::Bool)]
#[case::skip_or("flag || stop()", " || flag", BuiltinType::Bool)]
#[case::required_left("stop()", " && flag", BuiltinType::Never)]
#[case::required_right("1i64 + stop()", " + 2i64", BuiltinType::Never)]
#[case::required_receiver("stop()", ".missing", BuiltinType::Never)]
fn only_required_divergence_propagates_through_a_chain(
    #[case] start: &str,
    #[case] link: &str,
    #[case] expected: BuiltinType,
) {
    let text = format!(
        "fn stop() -> ! {{ loop {{}} }} fn chain(flag: bool) -> bool {{ {start}{} }}",
        link.repeat(LINKS)
    );
    let (analysis, tail) = check(&text, Route::Direct, true);
    assert_eq!(
        analysis.facts().typed.type_table().expr_type(tail),
        Some(Ty::builtin(expected))
    );
}

#[rstest]
#[case::index("[stop()]")]
#[case::method_argument(".hop(stop())")]
fn divergent_postfix_operand_prevents_later_dispatch(#[case] link: &str) {
    let text = format!(
        "{NODE}\nfn stop() -> ! {{ loop {{}} }} fn chain(x: Node) -> bool {{ x{}{link}.missing() }}",
        ".next".repeat(LINKS)
    );
    let (analysis, tail) = check(&text, Route::Direct, true);
    let table = analysis.facts().typed.type_table();
    assert_eq!(table.expr_type(tail), Some(Ty::builtin(BuiltinType::Never)));
    assert_eq!(
        table.call_resolution(tail).unwrap().target,
        CallTarget::TerminatingCallee
    );
}

#[rstest]
#[case::last_branch_completes("{ 7 }", BuiltinType::I64)]
#[case::condition_diverges("if stop() { false } else { 7i64 }", BuiltinType::Never)]
fn else_if_completion_depends_on_the_reachable_branches(
    #[case] last: &str,
    #[case] expected: BuiltinType,
) {
    let text = format!(
        "fn stop() -> ! {{ loop {{}} }} fn chain(flag: bool) -> i64 {{ {}{last} }}",
        "if flag { return 1i64; } else ".repeat(LINKS)
    );
    let (analysis, tail) = check(&text, Route::Direct, true);
    assert_eq!(
        analysis.facts().typed.type_table().expr_type(tail),
        Some(Ty::builtin(expected))
    );
}

#[test]
fn divergent_left_operand_does_not_hide_a_bad_right_operand() {
    let text = format!(
        "fn chain(flag: bool) -> bool {{ (return flag){} || 7i32 }}",
        " || flag".repeat(LINKS)
    );
    let (analysis, _) = check(&text, Route::Direct, false);
    let [error] = analysis.diagnostics() else {
        panic!("{:?}", analysis.diagnostics())
    };
    assert!(matches!(
        error.kind,
        DiagnosticKind::BinaryOperandTypeMismatch { operator: "||", .. }
    ));
    let span = error.span.unwrap();
    assert_eq!(&text[span.start..span.end], "7i32");
}
