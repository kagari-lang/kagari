use crate::{
    AnalysisResult, AnalyzedModule,
    analysis::error::AnalysisError,
    db::SemanticDb,
    tests::analyze_with_standard,
    typeck::table::{CallTarget, ResolvedInterfaceImplementation},
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{BodyOwner, HirOwner},
};
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_types::{
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{cell::RefCell, sync::Arc};

mod chains;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Direct,
    Fallback,
    Forced,
    Cancelled,
}

#[derive(Default)]
struct Probe {
    forced: bool,
    cancel_on_retry: Option<&'static str>,
    routes: Vec<(String, Route)>,
}

thread_local! {
    static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

struct ResetProbe;

impl Drop for ResetProbe {
    fn drop(&mut self) {
        PROBE.with_borrow_mut(|current| *current = None);
    }
}

fn observe<T>(probe: Probe, run: impl FnOnce() -> T) -> (T, Vec<(String, Route)>) {
    PROBE.with_borrow_mut(|current| assert!(current.replace(probe).is_none()));
    let _reset = ResetProbe;
    let value = run();
    let probe = PROBE.with_borrow_mut(|current| current.take().unwrap());
    (value, probe.routes)
}

pub(super) fn force_solve() -> bool {
    PROBE.with_borrow(|current| current.as_ref().is_some_and(|probe| probe.forced))
}

pub(super) fn record(name: &str, route: Route) {
    PROBE.with_borrow_mut(|current| {
        if let Some(probe) = current {
            probe.routes.push((name.into(), route));
        }
    });
}

pub(super) fn cancel_retry(name: &str, cancel: &CancellationToken) {
    if PROBE.with_borrow(|current| {
        current.as_ref().and_then(|probe| probe.cancel_on_retry) == Some(name)
    }) {
        cancel.cancel();
    }
}

fn fixture() -> Arc<SourceFile> {
    Arc::new(SourceFile::new(
        "direct-trial.kgr",
        include_str!("../../../../tests/fixtures/typeck/direct-trial.kgr"),
    ))
}

fn analyze(
    source: &Arc<SourceFile>,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    let mut db = SemanticDb::default();
    db.set_max_semantic_diagnostics(limit);
    analyze_with_db(&mut db, source, cancel)
}

fn analyze_with_db(
    db: &mut SemanticDb,
    source: &Arc<SourceFile>,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    let captured =
        crate::tests::with_foundation_sources(SourceSnapshot::single_file(source.clone()));
    let project = db.snapshot(captured, cancel)?;
    Ok(project
        .module(source.id())
        .unwrap()
        .analyze(cancel)?
        .clone())
}

#[test]
fn direct_and_fallback_match_forced_solving_before_body_publication() {
    let source = fixture();
    let cancel = CancellationToken::default();
    for limit in [usize::MAX, 1] {
        let (direct, routes) = observe(Probe::default(), || {
            analyze(&source, limit, &cancel).unwrap()
        });
        let (legacy, forced) = observe(
            Probe {
                forced: true,
                ..Probe::default()
            },
            || analyze(&source, limit, &cancel).unwrap(),
        );
        for (name, route) in [
            ("direct", Route::Direct),
            ("mismatch", Route::Direct),
            ("overflow", Route::Direct),
            ("incomplete_match", Route::Direct),
            ("repeats", Route::Direct),
            ("late", Route::Fallback),
            ("empty", Route::Fallback),
            ("hole", Route::Fallback),
            ("callback", Route::Fallback),
            ("sibling", Route::Fallback),
            ("projected", Route::Fallback),
            ("propagated", Route::Direct),
            ("SEED", Route::Direct),
        ] {
            assert!(
                routes.iter().any(|(n, r)| n == name && *r == route),
                "{name}: {routes:?}"
            );
            assert!(forced.iter().any(|(n, r)| n == name && *r == Route::Forced));
        }
        assert_eq!(direct.diagnostics(), legacy.diagnostics());
        let seed = direct.facts().lowered.module.headers.statics[0].id;
        let old_seed = legacy.facts().lowered.module.headers.statics[0].id;
        assert_eq!(
            direct
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Static(seed)),
            legacy
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Static(old_seed)),
        );
        assert!(
            matches!(
                direct.diagnostics()[0].kind,
                DiagnosticKind::ReturnTypeMismatch { .. }
            ),
            "{:#?}",
            direct.diagnostics()
        );
        let tail = direct.diagnostics()[0].span.unwrap();
        let annotation = direct.diagnostics()[0].related().unwrap();
        assert_eq!(&source.text()[tail.start..tail.end], "true");
        assert_eq!(&source.text()[annotation.start..annotation.end], "i32");
        if limit == usize::MAX {
            let has = |predicate: fn(&DiagnosticKind) -> bool| {
                direct.diagnostics().iter().any(|d| predicate(&d.kind))
            };
            assert!(has(|kind| matches!(
                kind,
                DiagnosticKind::InvalidLiteral { .. }
            )));
            assert!(has(|kind| matches!(
                kind,
                DiagnosticKind::NonExhaustiveEnumMatch { .. }
            )));
        } else {
            assert_eq!(direct.diagnostics().len(), 2);
            assert!(matches!(
                direct.diagnostics()[1].kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "semantic diagnostics",
                    limit: 1
                }
            ));
        }
        for (function, other) in direct
            .facts()
            .lowered
            .module
            .headers
            .functions
            .iter()
            .zip(&legacy.facts().lowered.module.headers.functions)
        {
            let actual = direct
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Function(function.id));
            if function.name == "mismatch" {
                assert!(!actual.unwrap().is_valid());
            }
            if function.name == "projected" && limit == usize::MAX {
                assert!(actual.unwrap().is_valid(), "{:#?}", direct.diagnostics());
            }
            let expected = legacy
                .facts()
                .typed
                .type_table()
                .body(BodyOwner::Function(other.id));
            assert!(
                actual == expected,
                "{}: direct {actual:#?}\nforced {expected:#?}",
                function.name
            );
        }
    }
}

#[test]
fn later_operands_restore_context_for_interface_coercions() {
    let source = Arc::new(SourceFile::new(
        "direct-later-context.kgr",
        include_str!("../../../../tests/fixtures/typeck/direct-later-context.kgr"),
    ));
    let cancel = CancellationToken::default();
    let (direct, routes) = observe(Probe::default(), || {
        analyze(&source, usize::MAX, &cancel).unwrap()
    });
    let (legacy, forced) = observe(
        Probe {
            forced: true,
            ..Probe::default()
        },
        || analyze(&source, usize::MAX, &cancel).unwrap(),
    );
    assert!(
        legacy.diagnostics().is_empty(),
        "{:?}",
        legacy.diagnostics()
    );
    assert_eq!(direct.diagnostics(), legacy.diagnostics());

    let facts = direct.facts();
    let module = &facts.lowered.module;
    let table = facts.typed.type_table();
    for (name, route) in [
        ("update_from_base", Route::Fallback),
        ("update_with_context", Route::Direct),
        ("associated_from_argument", Route::Fallback),
        ("associated_with_explicit_context", Route::Direct),
        ("callable_from_argument", Route::Fallback),
        ("callable_with_result_context", Route::Direct),
    ] {
        assert!(
            routes.iter().any(|(n, r)| n == name && *r == route),
            "{name}: {routes:?}"
        );
        assert!(forced.iter().any(|(n, r)| n == name && *r == Route::Forced));
        let owner = BodyOwner::Function(
            module
                .headers
                .functions
                .iter()
                .find(|f| f.name == name)
                .unwrap()
                .id,
        );
        let old_owner = BodyOwner::Function(
            legacy
                .facts()
                .lowered
                .module
                .headers
                .functions
                .iter()
                .find(|f| f.name == name)
                .unwrap()
                .id,
        );
        let body = table.body(owner).unwrap();
        assert!(body.is_valid(), "{name}");
        assert_eq!(
            Some(body),
            legacy.facts().typed.type_table().body(old_owner),
            "{name}"
        );

        let conversions: Vec<_> = module
            .nodes
            .expressions()
            .filter(|(id, _)| id.owner() == HirOwner::Body(owner))
            .filter_map(|(id, _)| table.interface_coercion(id))
            .collect();
        let [conversion] = conversions.as_slice() else {
            panic!("{name}: {conversions:?}");
        };
        assert!(matches!(
            conversion.implementation,
            ResolvedInterfaceImplementation::Declared { .. }
        ));
        assert!(
            matches!(conversion.concrete_type.kind(), TyKind::Struct(ty) if ty.declaration.name() == Some("Concrete"))
        );
        assert_eq!(conversion.interface_type.declaration.name(), Some("Reader"));
        assert_eq!(
            conversion.interface_type.arguments,
            [Ty::builtin(BuiltinType::I64)]
        );
    }
}

#[test]
fn nested_caller_bound_infers_result_error() {
    let text = include_str!("../../../../tests/fixtures/typeck/nested-caller-bound.kgr");
    let source = SourceFile::new("nested-caller-bound.kgr", text);
    for forced in [false, true] {
        let (analysis, routes) = observe(
            Probe {
                forced,
                ..Probe::default()
            },
            || analyze_with_standard(&source).unwrap(),
        );
        assert!(
            analysis.diagnostics().is_empty(),
            "forced={forced}: {:?}",
            analysis.diagnostics()
        );
        let facts = analysis.facts();
        let module = &facts.lowered.module;
        for (name, route, call) in [
            ("forward", Route::Fallback, "Ok(42)"),
            ("intrinsic", Route::Fallback, "Ok(43)"),
            ("explicit", Route::Direct, "Ok::<i32, String>(42)"),
        ] {
            let expected = if forced { Route::Forced } else { route };
            assert!(routes.contains(&(name.into(), expected)), "{routes:?}");
            let (ok, _) = module
                .nodes
                .expressions()
                .find(|(id, _)| {
                    let span = module.expr_span(*id);
                    &text[span.start..span.end] == call
                })
                .unwrap();
            let ty = facts.typed.type_table().expr_type(ok).unwrap();
            let TyKind::Enum(result) = ty.kind() else {
                panic!("{name}: {ty:?}")
            };
            assert_eq!(result.declaration, binding::result_declaration());
            assert_eq!(
                result.arguments,
                [
                    Ty::builtin(BuiltinType::I32),
                    Ty::builtin(BuiltinType::String)
                ]
            );
        }
        assert!(analysis.into_codegen().is_ok());
    }
}

#[test]
fn inferred_index_key_gets_context_before_numeric_defaults() {
    let text = include_str!("../../../../tests/fixtures/typeck/index-key-context.kgr");
    let source = Arc::new(SourceFile::new("index-key-context.kgr", text));
    let cancel = CancellationToken::default();
    let (analysis, routes) = observe(Probe::default(), || {
        analyze(&source, usize::MAX, &cancel).unwrap()
    });
    assert!(
        routes
            .iter()
            .any(|(name, route)| name == "inferred_key" && *route == Route::Fallback),
        "{routes:?}"
    );

    let [diagnostic] = analysis.diagnostics() else {
        panic!("{:?}", analysis.diagnostics());
    };
    assert!(
        matches!(&diagnostic.kind, DiagnosticKind::InvalidIndexTarget { type_name, .. } if type_name == "Bucket<i32>")
    );
    let span = diagnostic.span.unwrap();
    assert_eq!(&text[span.start..span.end], "values[0i32]");

    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let table = facts.typed.type_table();
    for (name, valid) in [("inferred_key", true), ("wrong_key", false)] {
        let function = module
            .headers
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        let owner = BodyOwner::Function(function.id);
        let (site, key) = module
            .nodes
            .expressions()
            .find_map(|(id, expr)| match expr.kind {
                ExprKind::Index { index, .. } if id.owner() == HirOwner::Body(owner) => {
                    Some((id, index))
                }
                _ => None,
            })
            .unwrap();
        let call = table.call_resolution(site);
        assert_eq!(table.body(owner).unwrap().is_valid(), valid);
        if valid {
            let u64_ty = Ty::builtin(BuiltinType::U64);
            assert_eq!(table.expr_type(key), Some(u64_ty.clone()));
            assert_eq!(table.expr_type(site), Some(Ty::builtin(BuiltinType::I32)));
            let CallTarget::TraitMethod { interface, .. } = &call.unwrap().target else {
                panic!("expected a checked Index call");
            };
            assert_eq!(
                Protocol::from_definition(&interface.declaration),
                Some(Protocol::Index)
            );
            assert_eq!(interface.arguments, [u64_ty]);
        } else {
            assert!(
                call.is_none(),
                "the explicitly wrong key must not select Index"
            );
        }
    }
}

#[test]
fn cancellation_at_retry_boundary_never_enters_solver() {
    let source = fixture();
    let cancel = CancellationToken::default();
    let (result, routes) = observe(
        Probe {
            cancel_on_retry: Some("late"),
            ..Probe::default()
        },
        || analyze(&source, usize::MAX, &cancel),
    );
    assert!(matches!(result, Err(AnalysisError::Cancelled)));
    let routes: Vec<_> = routes
        .into_iter()
        .filter_map(|(name, route)| (name == "late").then_some(route))
        .collect();
    assert_eq!(routes, [Route::Cancelled]);
}
