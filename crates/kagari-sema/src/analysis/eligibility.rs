//! Semantic eligibility evidence for consumers of recoverable snapshots.

/// Whether a body's bindings and types completed under a valid shared environment.
/// This evidence is independent of the retained diagnostic count. It does not
/// authorize compilation of an erroneous dependency closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyEligibility {
    Unavailable,
    Complete,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::SemanticDb,
        typeck::diagnostics::{BodyAnchor, ItemAnchor},
    };
    use kagari_hir::hir::{ids::BodyOwner, nodes::BodySourceKind};
    use kagari_source::{
        diagnostic::DiagnosticKind,
        source_database::{SourceDatabase, SourceLayer},
    };

    #[test]
    fn positive_body_evidence_survives_truncation_but_not_shared_signature_errors() {
        for limit in [0, 1, 100] {
            for (broken, healthy_eligible) in [
                ("fn broken()->i32{true}", true),
                ("fn broken(x:Missing){}", false),
            ] {
                let mut source = SourceDatabase::default();
                let file = source
                    .set(
                        "eligibility.kgr",
                        format!("{broken}\nfn healthy()->i32{{val unused=10;42}}"),
                        SourceLayer::Base,
                    )
                    .unwrap();
                let mut db = SemanticDb::default();
                db.set_max_semantic_diagnostics(limit);
                let snapshot = db.snapshot(source.snapshot(), &Default::default()).unwrap();
                let analysis = snapshot.module(file).unwrap();
                let healthy = analysis
                    .analyze(&Default::default())
                    .unwrap()
                    .facts()
                    .lowered
                    .module
                    .headers
                    .functions
                    .iter()
                    .find(|function| function.name == "healthy")
                    .unwrap();
                assert_eq!(
                    analysis
                        .body_eligibility(healthy.id, &Default::default())
                        .unwrap()
                        == BodyEligibility::Complete,
                    healthy_eligible
                );
                let facts = analysis.analyze(&Default::default()).unwrap().facts();
                let broken_function = &facts.lowered.module.headers.functions[0];
                if healthy_eligible {
                    let body = facts
                        .typed
                        .body(BodyOwner::Function(broken_function.id))
                        .unwrap();
                    let error = body
                        .diagnostics()
                        .iter()
                        .find(|error| {
                            matches!(error.kind, DiagnosticKind::ReturnTypeMismatch { .. })
                        })
                        .unwrap();
                    assert_eq!(
                        error.anchor,
                        BodyAnchor::Node {
                            kind: BodySourceKind::Expr,
                            slot: 0
                        }
                    );
                    let projected = error.project(
                        &facts.lowered.module,
                        BodyOwner::Function(broken_function.id),
                    );
                    let value = projected.span.unwrap();
                    assert_eq!(&broken[value.start..value.end], "true");
                    assert_eq!(
                        projected.related(),
                        Some(
                            facts
                                .lowered
                                .module
                                .type_ref_span(broken_function.return_type.unwrap())
                        )
                    );
                } else {
                    let annotation = broken_function.params[0].ty;
                    let error = facts
                        .signatures
                        .facts()
                        .diagnostics()
                        .iter()
                        .find(|error| matches!(error.kind, DiagnosticKind::UnknownType { .. }))
                        .unwrap();
                    assert_eq!(error.anchor, ItemAnchor::TypeRef(annotation));
                    assert_eq!(
                        error.project(&facts.lowered).span,
                        Some(facts.lowered.module.type_ref_span(annotation))
                    );
                }
                assert!(snapshot.check_program(file, &Default::default()).is_err());
                assert!(
                    analysis
                        .analyze(&Default::default())
                        .unwrap()
                        .diagnostics()
                        .iter()
                        .any(|diagnostic| diagnostic.severity
                            == kagari_source::diagnostic::Severity::Error)
                );
            }
        }
    }
}
