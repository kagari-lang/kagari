use crate::{
    db::SemanticDb,
    tests::{analyze_with_standard, with_foundation_sources},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind, Evidence},
    presentation::DiagnosticSource,
    source::SourceFile,
    source_database::SourceSnapshot,
};

#[test]
fn failed_derived_requirements_identify_the_member_at_each_use() {
    let text = include_str!("../../tests/fixtures/analysis/derive_bounds/uses.kgr");
    let cancel = Default::default();
    let source = SourceFile::new("uses.kgr", text);
    let file = source.id();
    let inputs = with_foundation_sources(SourceSnapshot::single_file(source.into()));
    let snapshot = SemanticDb::default().snapshot(inputs, &cancel).unwrap();
    let analysis = snapshot.module(file).unwrap().analyze(&cancel).unwrap();
    let diagnostics = analysis.diagnostics();
    assert_eq!(diagnostics.len(), 4, "{diagnostics:?}");
    let at = |site: &str| {
        diagnostics
            .iter()
            .find(|d| {
                d.span
                    .is_some_and(|span| &text[span.start..span.end] == site)
            })
            .unwrap_or_else(|| panic!("{site}: {diagnostics:?}"))
    };
    let equality = at("b");
    let qualified = at("<Key<Missing> as Check>::check");
    assert!(matches!(
        equality.kind,
        DiagnosticKind::BinaryOperandTypeMismatch { operator: "==", .. }
    ));
    assert!(
        matches!(&qualified.kind, DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. } if trait_name == "Check")
    );
    for diagnostic in [equality, qualified] {
        let record = snapshot.diagnostic_record(file, diagnostic, |_| DiagnosticSource::Editable);
        assert_eq!(
            record.labels[1].message,
            "the derived implementation requires this member"
        );
        let member = record.labels[1].span.range;
        assert_eq!(&text[member.start..member.end], "value");
        assert!(
            matches!(diagnostic.evidence.as_deref(), Some(Evidence::Member(id))
            if id.name() == Some("value") && id.parent().and_then(|owner| owner.name()) == Some("Key")),
            "{diagnostic:?}"
        );
    }
    let conflict = at("plain");
    assert!(matches!(
        conflict.kind,
        DiagnosticKind::BinaryOperandTypeMismatch { operator: "!=", .. }
    ));
    assert!(conflict.evidence.is_none());
    let ordinary = at("<Missing as Check>::check");
    assert!(
        matches!(&ordinary.kind, DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
            if type_name == "Missing" && trait_name == "Check")
    );
    assert!(ordinary.evidence.is_none());
}

#[test]
fn broken_signatures_preserve_parameter_slots_without_cascading_arity_errors() {
    let analysis = analyze_with_standard(&SourceFile::new(
        "bad",
        "fn broken(x: Absent) -> Absent { x } fn good() -> i32 { 7 } fn call() { broken(1); }",
    ))
    .expect("installed declaration analysis");
    let broken = analysis
        .facts()
        .typed
        .signatures
        .functions()
        .iter()
        .find(|f| f.name == "broken")
        .unwrap();
    assert_eq!(broken.params.len(), 1);
    assert_eq!(broken.params[0].ty, Ty::error());
    assert_eq!(broken.return_type, Ty::error());
    assert_eq!(
        analysis
            .facts()
            .typed
            .signatures
            .functions()
            .iter()
            .find(|f| f.name == "good")
            .unwrap()
            .return_type,
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        analysis.diagnostics().len(),
        2,
        "{:?}",
        analysis.diagnostics()
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn where_bounds_distinguish_unknown_and_unsatisfied_targets() {
    let source = SourceFile::new(
        "where_target_recovery.kgr",
        include_str!("../../tests/fixtures/analysis/where_target_recovery.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    let diagnostics = analysis.diagnostics();
    assert!(
        diagnostics.iter().any(|d| matches!(
            &d.kind, DiagnosticKind::InvalidBoundTarget { name } if name == "Absent"
        )),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|d| matches!(
            &d.kind, DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
                if type_name == "P" && trait_name == "PartialEq"
        )),
        "{diagnostics:?}"
    );
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn impl_where_constraints_are_inherited_without_leaking_through_shadowing() {
    for source in [
        "use std::collections::{HashSet};\nuse std::hash::{Hash};\nstruct P { val n: i32 } impl<T: Eq + Hash> P { fn count(self, items: HashSet<T>) -> u64 { items.len() } }",
        "use std::collections::{HashSet};\nuse std::hash::{Hash};\nstruct P { val n: i32 } impl<T> P where T: Eq + Hash { fn count(self, items: HashSet<T>) -> u64 { items.len() } }",
    ] {
        let analysis = analyze_with_standard(&SourceFile::new("bounds.kgr", source))
            .expect("installed declaration analysis");
        assert!(
            analysis.diagnostics().is_empty(),
            "{:?}",
            analysis.diagnostics()
        );
        let shadowed = source.replace("fn count(self", "fn count<T>(self");
        let analysis = analyze_with_standard(&SourceFile::new("shadow.kgr", shadowed))
            .expect("installed declaration analysis");
        assert_eq!(
            unsatisfied_shadowed_bounds(analysis.diagnostics()),
            ["Eq", "Hash"]
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn self_substitution_is_shared_by_impl_checks_and_static_trait_calls() {
    let source = "trait Copy { fn copy(self) -> Self; } struct P { val n: i32 } impl Copy for P { fn copy(self) -> P { P { n: self.n } } } fn duplicate<T: Copy>(value: T) -> T { value.copy() }";
    let analysis = analyze_with_standard(&SourceFile::new("self-substitution.kgr", source))
        .expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn shadowed_generic_parameters_cannot_exchange_values_by_spelling() {
    let source = "impl<T> [T] { fn wrong<T>(self, value: T) -> T { self[0] } }";
    let analysis = analyze_with_standard(&SourceFile::new("shadow-types.kgr", source))
        .expect("installed declaration analysis");
    assert!(!analysis.diagnostics().is_empty());
    assert!(analysis.into_codegen().is_err());
    let corrected = source.replace("self[0]", "value");
    let analysis = analyze_with_standard(&SourceFile::new("shadow-types.kgr", corrected))
        .expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn implicit_receiver_constraints_survive_method_parameter_shadowing() {
    let source = "use std::collections::{HashSet};\nuse std::hash::{Hash};\nimpl<T: Eq + Hash> HashSet<T> { fn size<T>(self, value: T) -> u64 { self.len() } }";
    let analysis = analyze_with_standard(&SourceFile::new("receiver-bounds.kgr", source))
        .expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn method_where_constraints_do_not_leak_to_sibling_methods() {
    let source = "use std::collections::{HashSet};\nuse std::hash::{Hash};\nstruct P { val n: i32 } impl<T> P { fn allowed(self, values: HashSet<T>) -> u64 where T: Eq + Hash { values.len() } fn rejected(self, values: HashSet<T>) -> u64 { values.len() } }";
    let analysis = analyze_with_standard(&SourceFile::new("siblings.kgr", source))
        .expect("installed declaration analysis");
    let errors = analysis.diagnostics();
    assert_eq!(unsatisfied_shadowed_bounds(errors), ["Eq", "Hash"]);
    assert!(
        errors
            .iter()
            .all(|error| error.span.unwrap().start > source.find("fn rejected").unwrap())
    );
    assert!(analysis.into_codegen().is_err());
}

fn unsatisfied_shadowed_bounds(diagnostics: &[Diagnostic]) -> Vec<&str> {
    let mut bounds = diagnostics
        .iter()
        .map(|diagnostic| match &diagnostic.kind {
            DiagnosticKind::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } if type_name == "T" => trait_name.as_str(),
            other => panic!("unexpected diagnostic: {other:?}"),
        })
        .collect::<Vec<_>>();
    bounds.sort_unstable();
    bounds.dedup();
    bounds
}

#[test]
fn inherited_unknown_bounds_are_reported_once_at_the_reference() {
    let source =
        "struct P { val n: i32 } impl<T: Missing> P { fn first(self) {} fn second(self) {} }";
    let analysis = analyze_with_standard(&SourceFile::new("unknown.kgr", source))
        .expect("installed declaration analysis");
    assert_eq!(
        analysis.diagnostics().len(),
        1,
        "{:?}",
        analysis.diagnostics()
    );
    assert_eq!(
        analysis.diagnostics()[0].span.unwrap().start,
        source.find("Missing").unwrap()
    );
}

#[test]
fn applied_constraints_preserve_type_arguments() {
    let source = "trait Show<T> { fn show(self); } fn read<T: Show<i32>>(value: T) {}";
    let analysis = analyze_with_standard(&SourceFile::new("applied.kgr", source))
        .expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let read = facts
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.name == "read")
        .unwrap();
    assert!(
        matches!(facts.typed.type_table.constraint(facts.lowered.module.headers.generic_parameter(read.generic_params[0]).bounds[0].ty),
        Some(instance)
            if instance.arguments == [Ty::builtin(kagari_types::scalar::BuiltinType::I32)])
    );
    assert!(analysis.into_codegen().is_ok());
}

#[test]
fn erroneous_calls_and_indices_never_enter_codegen() {
    for source in [
        "fn main() { 1(); }",
        "fn main() { 1[0]; }",
        "fn main() { [1][true]; }",
    ] {
        let analysis = analyze_with_standard(&SourceFile::new("bad", source))
            .expect("installed declaration analysis");
        assert!(!analysis.diagnostics().is_empty(), "accepted {source}");
        assert!(analysis.into_codegen().is_err(), "accepted {source}");
    }
}

#[test]
fn unresolved_operands_report_the_original_name_error() {
    for expression in ["missing + 1", "missing.foo().bar()"] {
        let source = SourceFile::new("bad", format!("fn main() -> i32 {{ {expression} }}"));
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let [diagnostic] = analysis.diagnostics() else {
            panic!("{expression}: {:?}", analysis.diagnostics());
        };
        assert!(
            matches!(&diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "missing")
        );
        let span = diagnostic.span.unwrap();
        assert_eq!(&source.text()[span.start..span.end], "missing");
        assert!(analysis.into_codegen().is_err());
    }
}
