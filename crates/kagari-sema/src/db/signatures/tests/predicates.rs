use super::{
    AnalysisError, CancellationToken, CatalogView, DiagnosticKind, FileId, ProjectView, SemanticDb,
    SourceDatabase, SourceLayer, Span, TyKind, query,
};
use crate::{
    aggregates::implementations::{ImplementationSearchContext, ImplementationSearchLimits},
    language::semantics::ProtocolSemantics,
    tests::cancellation::{Checkpoint, on_checkpoint},
};
use kagari_source::diagnostic::Evidence;
use kagari_types::language::Protocol;

fn project_with(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("bounds.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    (query(&mut SemanticDb::default(), &sources), id)
}

fn check_applications(catalog: &CatalogView<'_>, cases: &[(&str, Protocol, bool)]) {
    let samples = catalog
        .structures()
        .find(|item| item.declaration.name == "Samples")
        .unwrap();
    let search = ImplementationSearchContext {
        assumptions: &Default::default(),
        limits: ImplementationSearchLimits::PROOF,
        cancel: &CancellationToken::default(),
    };
    for &(name, protocol, expected) in cases {
        let sample = samples
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap();
        let required = protocol.nominal(catalog).unwrap();
        assert_eq!(
            catalog.proves_requirement(&required, &sample.ty, search),
            Ok(expected),
            "{name}: {protocol:?}"
        );
    }
}

#[test]
fn explicit_debug_is_contagious_and_rejects_opaque_fallbacks() {
    let text = include_str!("../../../../tests/fixtures/analysis/derive_bounds/explicit_debug.kgr");
    let (project, id) = project_with(text);
    let file = project.module(id).unwrap();
    let cancel = CancellationToken::default();
    let errors = file.signature_diagnostics(&cancel).unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let start = text.find("val plain: Plain").unwrap() + "val plain: ".len();
    assert_eq!(
        errors[0].span,
        Some(Span::new(start, start + "Plain".len()))
    );
    assert!(matches!(
        errors[0].kind,
        DiagnosticKind::InvalidDerive { .. }
    ));

    let aggregates = file.aggregates(&cancel).unwrap();
    let catalog = aggregates.scope(&cancel).unwrap();
    check_applications(
        &catalog,
        &[
            ("prim", Protocol::Debug, true),
            ("arr_good", Protocol::Debug, true),
            ("arr_plain", Protocol::Debug, false),
            ("opt_good", Protocol::Debug, true),
            ("opt_plain", Protocol::Debug, false),
            ("res_good", Protocol::Debug, true),
            ("res_plain", Protocol::Debug, false),
            ("tuple_good", Protocol::Debug, true),
            ("tuple_plain", Protocol::Debug, false),
            ("range_good", Protocol::Debug, true),
            ("range_plain", Protocol::Debug, false),
            ("wrap_good", Protocol::Debug, true),
            ("wrap_plain", Protocol::Debug, false),
            ("wrap_fn", Protocol::Debug, false),
            ("plain", Protocol::Debug, false),
            ("plain_val", Protocol::Debug, false),
            ("plain_enum", Protocol::Debug, false),
            ("closure", Protocol::Debug, false),
            ("host", Protocol::Debug, true),
            ("plain_host", Protocol::Debug, false),
            ("tuple_host", Protocol::Debug, true),
            ("tuple_plain_host", Protocol::Debug, false),
            ("opt_host", Protocol::Debug, true),
            ("opt_plain_host", Protocol::Debug, false),
            ("arr_host", Protocol::Debug, true),
            ("arr_plain_host", Protocol::Debug, false),
        ],
    );
}

#[test]
fn derived_bounds_follow_the_member_type_and_the_requested_protocol() {
    let text = include_str!("../../../../tests/fixtures/analysis/derive_bounds/generic.kgr");
    let (project, id) = project_with(text);
    let file = project.module(id).unwrap();
    let cancel = CancellationToken::default();
    let errors = file.signature_diagnostics(&cancel).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let aggregates = file.aggregates(&cancel).unwrap();
    let catalog = aggregates.scope(&cancel).unwrap();
    check_applications(
        &catalog,
        &[
            ("phantom", Protocol::Eq, true),
            ("phantom", Protocol::Hash, true),
            ("float_key", Protocol::PartialEq, true),
            ("float_key", Protocol::Eq, false),
            ("float_key", Protocol::Hash, false),
            ("manual", Protocol::Eq, true),
            ("wrapped", Protocol::Hash, true),
            ("projected_int", Protocol::Hash, true),
            ("projected_float", Protocol::Hash, false),
        ],
    );

    // The unconditional Wrapper impl makes a missing composite predicate
    // indistinguishable from the correct header on concrete applications.
    let hash = Protocol::Hash.nominal(&catalog).unwrap();
    let envelope = catalog
        .implementations_in(file.identity())
        .iter()
        .find(|row| {
            row.trait_type == hash
                && matches!(row.for_type.kind(), TyKind::Struct(n) if n.declaration.name() == Some("Envelope"))
        })
        .unwrap();
    let parameter = envelope.generic_params[0].as_type();
    assert!(envelope.bounds[&parameter].is_empty());
    let mut active = envelope
        .bounds
        .iter()
        .filter(|(_, bounds)| !bounds.is_empty());
    let (target, requirements) = active.next().unwrap();
    assert!(active.next().is_none());
    assert!(
        matches!(target.kind(), TyKind::Struct(n)
            if n.declaration.name() == Some("Wrapper") && n.single_argument() == Some(&parameter)),
        "{target:?}"
    );
    assert_eq!(requirements.as_slice(), &[hash]);
}

#[test]
fn derived_recursive_bounds_retry_after_cancellation_and_require_external_proofs() {
    let text = include_str!("../../../../tests/fixtures/analysis/derive_bounds/recursive.kgr");
    let (project, id) = project_with(text);
    let file = project.module(id).unwrap();
    let interrupted = CancellationToken::default();
    let signal = interrupted.clone();
    on_checkpoint(Checkpoint::DerivePredicates, move || signal.cancel());
    assert!(matches!(
        file.signature_diagnostics(&interrupted),
        Err(AnalysisError::Cancelled)
    ));
    assert!(project.signature_reuse().is_none());

    let cancel = CancellationToken::default();
    let errors = file.signature_diagnostics(&cancel).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let aggregates = file.aggregates(&cancel).unwrap();
    let catalog = aggregates.scope(&cancel).unwrap();
    check_applications(
        &catalog,
        &[
            ("rotated", Protocol::Hash, false),
            ("both", Protocol::Hash, true),
            ("partial_only", Protocol::PartialEq, false),
            ("stable", Protocol::Hash, true),
            ("chain_int", Protocol::Hash, true),
            ("chain_float", Protocol::Hash, false),
            ("node_int", Protocol::Hash, true),
            ("node_float", Protocol::Hash, false),
            // Right<X, Y> introduces X: Hash, which becomes B: Hash on Left<A, B>.
            ("valid_left", Protocol::Hash, true),
            ("invalid_left", Protocol::Hash, false),
            // Link requires the outer tag to implement Allowed. Only f64 does.
            ("allowed", Protocol::Hash, true),
            ("forbidden", Protocol::Hash, false),
        ],
    );
}

#[test]
fn derived_bounds_reject_closed_members_and_growing_recursion_at_their_types() {
    let text = include_str!("../../../../tests/fixtures/analysis/derive_bounds/rejected.kgr");
    let (project, id) = project_with(text);
    let file = project.module(id).unwrap();
    let cancel = CancellationToken::default();
    let errors = file.signature_diagnostics(&cancel).unwrap();
    assert_eq!(errors.len(), 5, "{errors:?}");
    let application = errors.iter().find(|d| matches!(&d.kind,
        DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name } if type_name == "Chain<f64>" && trait_name == "Hash"
    )).expect("the concrete application must meet the inferred bound");
    assert!(application.span.unwrap().start >= text.find("fn invalid").unwrap());
    assert!(
        matches!(application.evidence.as_deref(), Some(Evidence::Member(id)) if id.name() == Some("Next")),
        "{application:?}"
    );
    let reason = |member: &str| {
        let start = text.find(member).unwrap();
        let request = text[..start].rfind("Hash").unwrap();
        let error = errors
            .iter()
            .find(|d| {
                d.span == Some(Span::new(start, start + member.len()))
                    && d.related().is_some_and(|r| r.start == request)
            })
            .unwrap_or_else(|| panic!("missing error on {member}: {errors:?}"));
        assert_eq!(
            error.related(),
            Some(Span::new(request, request + "Hash".len()))
        );
        let DiagnosticKind::InvalidDerive { reason } = error.kind else {
            panic!("unexpected diagnostic: {error:?}");
        };
        reason
    };
    let unused = reason("f64");
    let growth = reason("Grow<(U, U), U>");
    let debug = text.find("Debug").unwrap();
    assert!(errors.iter().any(|error| {
        matches!(error.kind, DiagnosticKind::InvalidDerive { reason } if reason == growth)
            && error.related() == Some(Span::new(debug, debug + 5))
            && error
                .span
                .is_some_and(|site| &text[site.start..site.end] == "Grow<(U, U), U>")
    }));
    let deferred = reason("Chain<f64>");
    assert_ne!(growth, unused);
    assert_ne!(growth, deferred);
}
