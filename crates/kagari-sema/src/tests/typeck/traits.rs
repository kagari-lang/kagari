use super::*;
use kagari_types::ty::{NominalTy, Ty, TyKind};

use crate::{
    db::SemanticDb,
    tests::{analyze_with_standard, with_foundation_sources},
    typeck::table::{CallTarget, ResolvedInterfaceImplementation},
};
use kagari_base::identity::ModuleIdentity;
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceSnapshot};
use std::sync::Arc;

const FACTORY: &str = r#"
trait Factory { fn make() -> Self; }
struct Player { val health: i32 }
impl Factory for Player { fn make() -> Self { Player { health: 100 } } }
"#;

#[test]
fn contextual_trait_static_calls_share_checked_dispatch_and_expected_boundaries() {
    let source = SourceFile::new(
        "factory.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/factory-dispatch.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let checked = analysis
        .into_codegen()
        .expect("ordinary static trait calls");
    for name in [
        "contextual",
        "concrete",
        "qualified",
        "generic",
        "generic_owner",
        "alias",
        "shadowed_prelude",
        "value_shadow",
        "local_shadow",
    ] {
        let function = checked
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        let call = checked
            .lowered
            .module
            .block(checked.lowered.module.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap();
        let resolution = checked
            .typed
            .type_table
            .call_resolution(call)
            .expect("selected static call");
        assert!(
            matches!(resolution.target, CallTarget::TraitMethod { .. }),
            "{name}"
        );
        assert!(resolution.receiver.is_none(), "{name}");
        let signature = checked
            .typed
            .signatures
            .functions()
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        assert_eq!(
            checked.typed.type_table.protocol_receiver(call),
            Some(&signature.return_type),
            "{name}"
        );
    }
}

#[test]
fn contextual_trait_static_calls_constrain_general_declared_results() {
    let source = SourceFile::new(
        "factory-result.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/factory-result.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    analysis
        .into_codegen()
        .expect("structural result constraints");
}

#[test]
fn contextual_trait_static_calls_do_not_invent_self_from_implementations() {
    for extra in [
        "",
        "struct Other {} impl Factory for Other { fn make() -> Self { Other {} } }",
    ] {
        let source = SourceFile::new(
            "factory-context.kgr",
            format!("{FACTORY} {extra} fn main() {{ val player = Factory::make(); }}"),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
            &diagnostic.kind, DiagnosticKind::CannotInferGenericArgument { parameter, .. } if parameter == "Self"
        )), "{:?}", analysis.diagnostics());
        assert!(analysis.into_codegen().is_err());
    }
    let source = SourceFile::new(
        "factory-projection.kgr",
        r#"
trait Factory { type Item; fn make() -> Self::Item; }
struct Player {}
impl Factory for Player { type Item = i32; fn make() -> i32 { 42 } }
fn main() -> i32 { Factory::make() }
"#,
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
        &diagnostic.kind, DiagnosticKind::CannotInferGenericArgument { parameter, .. } if parameter == "Self"
    )), "{:?}", analysis.diagnostics());
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn contextual_trait_static_calls_require_proven_bounds_and_preserve_ambiguity() {
    for declaration in [
        include_str!("../../../tests/fixtures/typeck/traits/factory-missing-bound.kgr"),
        include_str!("../../../tests/fixtures/typeck/traits/factory-incompatible-bound.kgr"),
    ] {
        let source = SourceFile::new("factory-bound.kgr", declaration);
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(
            analysis.diagnostics().iter().any(|diagnostic| matches!(
                diagnostic.kind,
                DiagnosticKind::GenericBoundNotSatisfied { .. }
            )),
            "{:?}",
            analysis.diagnostics()
        );
        let facts = analysis.facts();
        for (call, expression) in facts.lowered.module.nodes.expressions() {
            if matches!(expression.kind, ExprKind::Call { .. }) {
                assert!(facts.typed.type_table.call_resolution(call).is_none());
                assert!(facts.typed.type_table.protocol_receiver(call).is_none());
            }
        }
        assert!(analysis.into_codegen().is_err());
    }
    let source = SourceFile::new(
        "factory-ambiguity.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/factory-ambiguity.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(diagnostic.kind, DiagnosticKind::AmbiguousMethod { .. })),
        "{:?}",
        analysis.diagnostics()
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn contextual_trait_static_calls_preserve_static_only_admission() {
    for declaration in [
        "fn dynamic(value: Factory) {}",
        "fn dynamic() { val value: Factory = Factory::make(); }",
    ] {
        let source = SourceFile::new("factory-shadow.kgr", format!("{FACTORY} {declaration}"));
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(!analysis.diagnostics().is_empty(), "{declaration}");
        assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
            diagnostic.kind,
            DiagnosticKind::InvalidInterfaceType { .. }
        )));
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn contextual_trait_static_calls_recovery_and_never_do_not_prove_a_receiver() {
    for declaration in [
        include_str!("../../../tests/fixtures/typeck/traits/factory-never.kgr"),
        include_str!("../../../tests/fixtures/typeck/traits/factory-recovery.kgr"),
    ] {
        let source = SourceFile::new("factory-recovery.kgr", declaration);
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
            &diagnostic.kind, DiagnosticKind::CannotInferGenericArgument { parameter, .. } if parameter == "Self"
        )), "{:?}", analysis.diagnostics());
        let facts = analysis.facts();
        for (call, expression) in facts.lowered.module.nodes.expressions() {
            if matches!(expression.kind, ExprKind::Call { .. }) {
                assert!(facts.typed.type_table.call_resolution(call).is_none());
                assert!(facts.typed.type_table.protocol_receiver(call).is_none());
            }
        }
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn contextual_trait_static_calls_keep_independent_argument_diagnostics() {
    let source = SourceFile::new(
        "factory-arguments.kgr",
        r#"
trait Factory { fn make(seed: i32) -> Self; }
struct Player {}
impl Factory for Player { fn make(seed: i32) -> Self { Player {} } }
fn main() { Factory::make(false, unknown); }
"#,
    );
    let analysis = analyze_with_standard(&source).unwrap();
    for expected in ["Self", "arity", "argument", "name"] {
        assert!(
            analysis
                .diagnostics()
                .iter()
                .any(|diagnostic| match (&diagnostic.kind, expected) {
                    (DiagnosticKind::CannotInferGenericArgument { parameter, .. }, "Self") =>
                        parameter == "Self",
                    (DiagnosticKind::CallArityMismatch { .. }, "arity") => true,
                    (DiagnosticKind::ArgumentTypeMismatch { origin: None, .. }, "argument") => true,
                    (DiagnosticKind::UnknownName { .. }, "name") => true,
                    _ => false,
                }),
            "{expected}: {:?}",
            analysis.diagnostics()
        );
    }
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn trait_method_where_bounds_keep_self_and_associated_output_owners() {
    let lowered = common::lower_ok(
        "trait Sequence { type Item; fn size(self) -> u64 where Self: Iterable<Item = Self::Item>, Self::Item: Eq; }",
    );
    let analyzed = analyze_with_standard(&lowered.source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("Self bounds in their declaring trait context");
    let typed = analyzed.typed;
    let method = typed
        .signatures
        .functions()
        .iter()
        .find(|function| function.name == "size")
        .unwrap();
    assert!(
        method
            .bounds
            .keys()
            .any(|ty| matches!((ty).kind(), TyKind::SelfType(_)))
    );
    assert!(method.bounds.keys().any(|ty| matches!((ty).kind(), TyKind::Projection { receiver, .. } if matches!((receiver.as_ref()).kind(), TyKind::SelfType(_)))));
}

#[test]
fn associated_projection_bounds_require_the_same_receiver_and_member() {
    for (projection, valid) in [
        ("<T as Carrier>::Item", true),
        ("<U as Carrier>::Item", false),
        ("<T as Carrier>::Other", false),
    ] {
        let source = SourceFile::new(
            "projection-bound.kgr",
            format!(
                r#"
trait Carrier {{ type Item; type Other; }}
fn take<T, I>(value: T) where T: Carrier<Item = I> {{}}
fn forward<T: Carrier, U: Carrier>(value: T) {{ take::<T, {projection}>(value); }}
"#
            ),
        );
        let result = analyze_with_standard(&source).unwrap();
        if valid {
            result
                .into_checked()
                .expect("reflexive associated equality");
        } else {
            assert!(
                result.diagnostics().iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::GenericBoundNotSatisfied { .. }
                )),
                "{:?}",
                result.diagnostics()
            );
        }
    }
}

#[test]
fn blanket_impl_headers_compare_receiver_and_trait_arguments_together() {
    let blanket = include_str!("../../../tests/fixtures/typeck/traits/blanket-header.kgr");
    for (other, overlaps) in [
        ("impl Ready<bool> for i32 {}", false),
        ("impl Ready<i32> for i32 {}", true),
        ("impl<U: Marker> Ready<U> for U {}", true),
    ] {
        let source = SourceFile::new("headers.kgr", format!("{blanket}{other}"));
        let analysis = analyze_with_standard(&source).unwrap();
        if overlaps {
            assert!(
                analysis.diagnostics().iter().any(|diagnostic| matches!(
                    &diagnostic.kind,
                    DiagnosticKind::InvalidTraitImpl { reason, .. } if reason == "overlapping impl"
                )),
                "{other}: {:?}",
                analysis.diagnostics()
            );
        } else {
            let checked = analysis.into_checked().expect("disjoint impl headers");
            let mut entries = checked
                .typed
                .type_table
                .signature_facts()
                .implementation_entries();
            let (_, interface, receiver, parameters, bounds, _) = entries
                .find(|(_, _, receiver, _, _, _)| matches!((receiver).kind(), TyKind::Parameter(_)))
                .expect("admitted blanket implementation");
            assert_eq!(receiver, &parameters[0].as_type());
            assert_eq!(
                interface.arguments.as_slice(),
                std::slice::from_ref(receiver)
            );
            assert_eq!(bounds[receiver].len(), 1);
        }
    }
}

#[test]
fn blanket_method_applications_infer_trait_arguments_from_call_signatures() {
    let source = SourceFile::new(
        "blanket-method.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/blanket-method.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let checked = analysis
        .into_codegen()
        .expect("ordinary trait method calls");
    for name in ["concrete", "generic", "from_argument"] {
        let function = checked
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap();
        let call = checked
            .lowered
            .module
            .block(checked.lowered.module.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap();
        let resolved = checked.typed.type_table.call_resolution(call).unwrap();
        let CallTarget::TraitMethod { method, interface } = &resolved.target else {
            panic!("{name}: not a trait call")
        };
        let signature = checked
            .typed
            .signatures
            .functions()
            .iter()
            .find(|f| f.name == name)
            .unwrap();
        let (arguments, method_name) = if name == "from_argument" {
            (vec![signature.params[0].ty.clone()], "accept")
        } else {
            let TyKind::Struct(packet) = signature.return_type.kind() else {
                panic!("expected Packet<D>")
            };
            (
                vec![packet.arguments[0].clone(), signature.params[1].ty.clone()],
                "deliver",
            )
        };
        assert_eq!(interface.arguments, arguments, "{name}");
        assert_eq!(resolved.receiver.is_some(), name != "from_argument");
        assert_eq!(
            checked.aggregates.trait_method(method).unwrap().name,
            method_name
        );
    }
}

#[test]
fn blanket_method_applications_require_a_destination_and_forward_evidence() {
    let declarations = include_str!("../../../tests/fixtures/typeck/traits/blanket-method.kgr");
    for caller in [
        "fn rejected(value: Packet<i32>) { val destination = value.deliver(true); }",
        "fn rejected<S, D>(value: S) -> Packet<D> { value.deliver(true) }",
    ] {
        let source = SourceFile::new("missing-method.kgr", format!("{declarations}{caller}"));
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(
            analysis.diagnostics().iter().any(
                |d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "deliver")
            ),
            "{caller}: {:?}",
            analysis.diagnostics()
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn bare_receiver_cannot_override_standard_formatting() {
    let owner = ModuleIdentity::new("kagari-core", ["checks"]).unwrap();
    let text = include_str!("../../../tests/fixtures/typeck/traits/bare-display.kgr");
    let source = Arc::new(SourceFile::new_in_module("format-impl.kgr", text, owner).unwrap());
    let id = source.id();
    let snapshots = SemanticDb::default()
        .snapshot(
            with_foundation_sources(SourceSnapshot::single_file(source)),
            &Default::default(),
        )
        .unwrap();
    let analysis = snapshots
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
        &diagnostic.kind,
        DiagnosticKind::InvalidTraitImpl { reason, .. } if reason.contains("standard protocol implementation cannot have a bare receiver")
    )), "{:?}", analysis.diagnostics());
}

#[test]
fn applied_impl_bounds_reuse_the_callers_generic_assumptions() {
    for (bound, valid) in [(": Marker", true), ("", false)] {
        let source = SourceFile::new(
            "applied-impl-bounds.kgr",
            format!(
                r#"
trait Marker {{}}
trait Ready {{}}
struct Wrap<T> {{ val value: T }}
impl<T: Marker> Ready for Wrap<T> {{}}
struct Needs<T: Ready> {{ val value: T }}
fn take<T: Ready>(value: T) {{}}
fn forward<T{bound}>(value: Wrap<T>) {{
    val checked: Needs<Wrap<T>> = Needs {{ value: value }};
    take(value);
}}
"#
            ),
        );
        let result = analyze_with_standard(&source).unwrap();
        if valid {
            result
                .into_checked()
                .expect("application and call searches retain the caller's Marker bound");
        } else {
            assert!(
                result.diagnostics().iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::GenericBoundNotSatisfied { .. }
                )),
                "{:?}",
                result.diagnostics()
            );
        }
    }
}

#[test]
fn conditional_application_proves_forwarded_outputs_after_substitution() {
    let fixture = include_str!("../../../tests/fixtures/typeck/traits/conditional-application.kgr");
    let check = |text: String| {
        let source = SourceFile::new("conditional-application.kgr", text);
        analyze_with_standard(&source).unwrap()
    };
    let valid = check(fixture.into());
    assert!(valid.diagnostics().is_empty(), "{:?}", valid.diagnostics());
    for caller in [
        "fn missing<S, D, O>(x: S, p: Needs<S, D, O>) { take::<S, D, O>(x); }",
        "fn wrong(x: Source<i32>, p: Needs<Source<i32>, Destination, bool>) { take::<Source<i32>, Destination, bool>(x); }",
        "struct Loop {} impl<S: Reverse<Loop>> Forward<S> for Loop { type Output = i32; }\nfn cycle<S>(x: S, p: Needs<S, Loop, i32>) { take::<S, Loop, i32>(x); }",
    ] {
        let text = format!("{fixture}{caller}");
        let invalid = check(text.clone());
        let spans: Vec<_> = invalid.diagnostics().iter().filter_map(|diagnostic| {
            if !matches!(&diagnostic.kind, DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. } if trait_name == "Reverse") {
                return None;
            }
            let span = diagnostic.span?;
            Some(&text[span.start..span.end])
        }).collect();
        // Signature application diagnostics point at the parameter, call diagnostics at the callee.
        assert!(
            spans.contains(&"p") && spans.contains(&"take"),
            "{caller}: {spans:?}"
        );
    }
}

#[test]
fn declaration_header_predicates_preserve_applied_receivers() {
    let text = include_str!("../../../tests/fixtures/typeck/traits/header-predicates.kgr");
    let source = SourceFile::new("header-predicates.kgr", text);
    let analysis = crate::analyze_source(&source).unwrap();
    let mut sites = analysis
        .diagnostics()
        .iter()
        .map(|diagnostic| {
            let DiagnosticKind::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } = &diagnostic.kind
            else {
                panic!("{diagnostic:?}")
            };
            assert_eq!(trait_name, "Marker");
            let span = diagnostic.span.unwrap();
            (span.start, &text[span.start..span.end], type_name.as_str())
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    let site = |prefix: &str, token, ty| (text.find(prefix).unwrap() + prefix.len(), token, ty);
    assert_eq!(
        sites,
        [
            site("fn bad(", "x", "Box<bool>"),
            site("fn bad(x: Wrap<bool>, ", "y", "Box<bool>"),
            site("fn bad(x: Wrap<bool>, y: Choice<bool>, ", "z", "Box<bool>"),
            (
                text.find("Reader<bool> for Number").unwrap(),
                "Reader<bool>",
                "Box<bool>"
            ),
            site("struct Impossible where Box<bool>: ", "Marker", "Box<bool>"),
            site("fn probe<U: ", "Reader<bool>", "Box<bool>"),
            site("fn unproven<T, U>() where U: ", "Reader<T>", "Box<T>"),
        ]
    );
}

#[test]
fn unused_trait_method_checks_closed_where_bound_on_trait_name() {
    let source = SourceFile::new(
        "where-bound-trait-name.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/where-bound-trait-name.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        matches!(analysis.diagnostics(), [diagnostic] if matches!(
            &diagnostic.kind,
            DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
                if type_name == "Sequence" && trait_name == "Eq"
        )),
        "{:?}",
        analysis.diagnostics()
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn where_bounds_accept_satisfied_and_rhs_dependent_predicates() {
    let source = SourceFile::new(
        "where-bound-valid.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/where-bound-valid.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    analysis.into_codegen().expect("valid where predicates");
}

#[test]
fn validates_trait_impl_and_interface_method_calls() {
    let lowered = common::lower_ok(
        r#"
trait Display {
    fn show(self) -> String;
}

struct Player {
    val name: String,
}

impl Display for Player {
    fn show(self) -> String {
        self.name
    }
}

fn show_interface(value: Display) -> String {
    value.show()
}

fn show_static<T>(value: T) -> String
where T: Display
{
    value.show()
}
"#,
    );
    let analyzed = analyze_with_standard(&lowered.source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("type checker should succeed");
    let typed = analyzed.typed;

    let show_interface = typed
        .signatures
        .functions()
        .iter()
        .find(|function| function.name == "show_interface")
        .expect("expected show_interface");
    assert_eq!(
        show_interface.params[0].ty,
        Ty::interface(NominalTy {
            associated_types: Default::default(),
            declaration: common::definition(
                &analyzed.declarations,
                &lowered,
                kagari_base::identity::DefinitionKind::Trait,
                "Display"
            ),
            arguments: Vec::new()
        })
    );
    assert_eq!(show_interface.return_type, Ty::builtin(BuiltinType::String));
}

#[test]
fn blanket_supertrait_impl_proves_parent_from_its_own_bound() {
    let fixture = include_str!("../../../tests/fixtures/typeck/traits/blanket-supertrait.kgr");
    let analyze = |text: &str| {
        let source = Arc::new(SourceFile::new("blanket-supertrait.kgr", text));
        let cancel = Default::default();
        let project = SemanticDb::default()
            .snapshot(SourceSnapshot::single_file(source.clone()), &cancel)
            .unwrap();
        project
            .module(source.id())
            .unwrap()
            .analyze(&cancel)
            .unwrap()
            .clone()
    };
    let checked = analyze(fixture)
        .into_codegen()
        .expect("the blanket impl's own Read bound must prove its required supertrait");
    let module = &checked.lowered.module;
    for name in ["concrete", "bounded"] {
        let function = module
            .headers
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        let tail = module
            .block(module.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap();
        let call = checked
            .typed
            .type_table
            .call_resolution(tail)
            .expect("checked call");
        assert!(
            matches!(&call.target, CallTarget::TraitMethod { method, interface }
            if method.name() == Some("pair") && interface.declaration.name() == Some("ReadExt"))
        );
        assert_eq!(call.type_arguments, [Ty::builtin(BuiltinType::Bool)]);
    }

    let invalid = analyze(&format!(
        "{fixture}\ntrait WrongOutput: Read<bool, Item = bool> {{}} impl<R: Read<bool, Item = i32>> WrongOutput for R {{}}"
    ));
    let [diagnostic] = invalid.diagnostics() else {
        panic!(
            "expected just the mismatched parent obligation: {:?}",
            invalid.diagnostics()
        );
    };
    assert!(
        matches!(&diagnostic.kind, DiagnosticKind::InvalidTraitImpl { trait_name, type_name, reason }
        if trait_name == "WrongOutput" && type_name == "R"
            && reason == "required supertrait `Read<bool, Item = bool>` is not implemented under these bounds"),
        "{diagnostic:?}"
    );
    assert!(invalid.into_codegen().is_err());
}

#[test]
fn trait_method_generic_binders_match_by_position() {
    let valid = common::lower_ok(
        "trait Convert { fn take<T>(self, value: T) -> T; } struct Holder {} impl Convert for Holder { fn take<U>(self, value: U) -> U { value } }",
    );
    let names = resolve_names(&valid).unwrap().into_checked().unwrap();
    check_module(&valid, &names)
        .into_checked()
        .expect("equivalent method binders should match");

    let invalid = common::lower_ok(
        "trait Convert { fn take<T>(self, value: T) -> T; } struct Holder {} impl Convert for Holder { fn take<U, V>(self, value: U) -> U { value } }",
    );
    let names = resolve_names(&invalid).unwrap().into_checked().unwrap();
    let diagnostics = check_module(&invalid, &names)
        .into_checked()
        .expect_err("different method binder arity should fail");
    assert!(diagnostics.iter().any(|diagnostic| matches!(
        &diagnostic.kind,
        DiagnosticKind::TraitMethodMismatch { reason, .. }
            if reason == "generic parameter count differs"
    )));
}

#[test]
fn private_trait_method_bounds_match_after_trait_and_method_substitution() {
    let valid = common::lower_ok(
        "trait Marker<T> {} trait Consumer<T> { fn take<U: Marker<T>>(self, value: U) -> U; } struct Holder {} impl Consumer<i32> for Holder { fn take<V: Marker<i32>>(self, value: V) -> V { value } }",
    );
    let names = resolve_names(&valid).unwrap().into_checked().unwrap();
    check_module(&valid, &names)
        .into_checked()
        .expect("equivalent applied method bounds should match");

    let invalid = common::lower_ok(
        "trait Marker<T> {} trait Consumer<T> { fn take<U: Marker<T>>(self, value: U) -> U; } struct Holder {} impl Consumer<i32> for Holder { fn take<V: Marker<bool>>(self, value: V) -> V { value } }",
    );
    let names = resolve_names(&invalid).unwrap().into_checked().unwrap();
    let diagnostics = check_module(&invalid, &names)
        .into_checked()
        .expect_err("different private method bounds should fail");
    assert!(diagnostics.iter().any(|diagnostic| matches!(
        &diagnostic.kind,
        DiagnosticKind::TraitMethodMismatch { reason, .. } if reason == "generic bound differs"
    )));
}

#[test]
fn inherited_interface_call_keeps_the_declaring_traits_arguments() {
    let lowered = common::lower_ok(include_str!(
        "../../../tests/fixtures/typeck/traits/applied-interface.kgr"
    ));
    let names = resolve_names(&lowered).unwrap().into_checked().unwrap();
    let typed = check_module(&lowered, &names)
        .into_checked()
        .expect("a non-generic method can use its declaring trait's arguments");
    let call = lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| typed.type_table.call_resolution(id))
        .expect("checked interface call");
    let CallTarget::TraitMethod { method, interface } = &call.target else {
        panic!("expected trait method, got {:?}", call.target);
    };
    assert_eq!(method.parent(), Some(&interface.declaration));
    let echo = typed
        .signatures
        .functions()
        .iter()
        .find(|fun| fun.name == "echo")
        .unwrap();
    let TyKind::SelfType(owner) = echo.params[0].ty.kind() else {
        panic!("expected declared Self receiver");
    };
    assert_eq!(owner, &interface.declaration);
    assert_eq!(interface.arguments, [Ty::builtin(BuiltinType::I32)]);
    assert!(call.type_arguments.is_empty());
    assert_eq!(
        call.signature.as_ref().unwrap().return_type,
        Ty::builtin(BuiltinType::I32)
    );
}

#[test]
fn static_trait_method_checks_bounds_and_forwards_generic_arguments() {
    let source = include_str!("../../../tests/fixtures/typeck/traits/static-generic-method.kgr");
    let valid = common::lower_ok(source);
    let checked = analyze_with_standard(&valid.source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("generic method call forwards a statically proven bound");
    let forward = checked
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.name == "forward")
        .unwrap();
    let body = checked.lowered.module.function_body(forward.id).unwrap();
    let tail = checked.lowered.module.block(body).tail_expr().unwrap();
    let call = checked.typed.type_table.call_resolution(tail).unwrap();
    assert!(matches!(call.target, CallTarget::TraitMethod { .. }));
    assert_eq!(
        call.type_arguments,
        [checked.typed.type_table.expr_type(tail).unwrap()]
    );

    let invalid = SourceFile::new(
        "static-generic-method.kgr",
        format!(
            "{source}\nstruct Unordered {{}} fn invalid<T: Transform>(receiver: T) {{ receiver.apply(Unordered {{}}); }}"
        ),
    );
    let diagnostics = analyze_with_standard(&invalid)
        .expect("installed declaration analysis")
        .into_checked()
        .expect_err("static trait calls must not bypass method-local bounds");
    assert!(diagnostics.iter().any(|diagnostic| matches!(
        diagnostic.kind,
        DiagnosticKind::GenericBoundNotSatisfied { .. }
    )));
}

#[test]
fn dynamic_interface_with_closed_projection_types_the_boxed_call() {
    let source = SourceFile::new(
        "closed-interface-projection.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/closed-interface-projection.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let run = module
        .headers
        .functions
        .iter()
        .find(|function| function.name == "run")
        .unwrap();
    let tail = module
        .block(module.function_body(run.id).unwrap())
        .tail_expr()
        .unwrap();
    let calls = &facts.typed.type_table;
    assert_eq!(calls.expr_type(tail), Some(Ty::builtin(BuiltinType::I16)));
    assert!(matches!(
        calls.call_resolution(tail).unwrap().target,
        CallTarget::TraitMethod { .. }
    ));
    let selected = module
        .nodes
        .expressions()
        .find_map(|(id, _)| calls.interface_coercion(id))
        .unwrap();
    assert_eq!(
        selected.interface_type.arguments,
        [Ty::builtin(BuiltinType::I32)]
    );
    assert!(analysis.into_codegen().is_ok());
}

#[test]
fn dynamic_trait_eligibility_checks_the_whole_applied_surface() {
    for (declaration, application, rejection) in [
        ("trait View { fn read(self) -> i32; }", "View", None),
        (
            "trait View { fn read(self) -> i32; fn map<T>(self) -> i32 { 42 } }",
            "View",
            Some("method `View.map` has method-local type parameters"),
        ),
        (
            "trait View { fn read(self) -> i32; fn other(self, value: [Self]); }",
            "View",
            Some("method `other` is not interface-compatible"),
        ),
        (
            "trait View { fn read(self) -> fn() -> Self; }",
            "View",
            Some("method `read` is not interface-compatible"),
        ),
        (
            "trait View { fn make() -> i32; }",
            "View",
            Some("method `make` is not interface-compatible"),
        ),
        (
            "trait View { const SIZE: i32; fn read(self) -> i32; }",
            "View",
            Some("trait `View`: associated constants"),
        ),
        (
            "trait View { type Item<T>; fn read(self) -> i32; }",
            "View",
            Some("trait `View`: generic associated types"),
        ),
        (
            "trait Parent { fn map<T>(self, item: T) -> T; } trait View: Parent {}",
            "View",
            Some("method `Parent.map` has method-local type parameters"),
        ),
        (
            "trait Related<T> {} trait View { fn read(self) where Self: Related<Self>; }",
            "View",
            Some("method `View.read` has a call constraint depending on erased Self"),
        ),
        (
            "trait View { type Item; fn read(self) -> Self::Item; }",
            "View<Item = i32>",
            None,
        ),
        (
            "trait View { type Item; fn read(self) -> Self::Item; }",
            "View",
            Some("trait `View`: interface values require bindings"),
        ),
        (
            "trait Parent { type Item; fn read(self) -> Self::Item; } trait View: Parent<Item = i32> {}",
            "View",
            None,
        ),
        (
            "trait View { fn read(self) -> i32 where Self: View; }",
            "View",
            None,
        ),
    ] {
        let static_source = SourceFile::new(
            "static-trait.kgr",
            format!("{declaration} fn use_static<T: View>() {{}}"),
        );
        let analysis = analyze_with_standard(&static_source).unwrap();
        assert!(
            analysis.diagnostics().is_empty(),
            "{declaration}: {:?}",
            analysis.diagnostics()
        );
        let source = SourceFile::new(
            "dynamic-trait.kgr",
            format!("{declaration} fn accept(value: {application}) {{}}"),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        assert_eq!(
            analysis.diagnostics().is_empty(),
            rejection.is_none(),
            "{declaration}: {:?}",
            analysis.diagnostics()
        );
        if let Some(expected) = rejection {
            assert!(
                analysis.diagnostics().iter().any(|diagnostic| matches!(
                    &diagnostic.kind,
                    DiagnosticKind::InvalidInterfaceType { trait_name, reason }
                        if trait_name == "View" && reason.starts_with(expected)
                )),
                "{declaration}: {:?}",
                analysis.diagnostics()
            );
        }
        assert_eq!(analysis.into_codegen().is_ok(), rejection.is_none());
    }
}

#[test]
fn dynamic_standard_traits_and_caller_known_outputs_use_structural_rules() {
    for (source, accepted) in [
        ("fn accept(value: std::fmt::Debug) {}", true),
        ("fn accept(value: std::fmt::Display) {}", true),
        ("fn accept(value: std::hash::Hash) {}", true),
        (
            "fn erase<T: std::fmt::Debug>(value: T) -> std::fmt::Debug { value }",
            true,
        ),
        (
            "trait Marker {} fn erase<T: Marker>(value: T) -> Marker { value }",
            true,
        ),
        (
            "trait Marker {} fn erase<T>(value: T) -> Marker { value }",
            false,
        ),
        (
            "trait Marker {} trait Child: Marker {} fn erase<T: Child>(value: T) -> Marker { value }",
            true,
        ),
        (
            "trait Read<K> {} fn erase<T: Read<i32>>(value: T) -> Read<bool> { value }",
            false,
        ),
        (
            "trait Read { type Item; fn read(self) -> Self::Item; } fn erase<T: Read<Item = i32>>(value: T) -> Read<Item = i32> { value }",
            true,
        ),
        (
            "trait Read { type Item; fn read(self) -> Self::Item; } fn erase<T: Read<Item = i32>>(value: T) -> Read<Item = bool> { value }",
            false,
        ),
        (
            "trait Marker {} trait Read { type Item: Marker; fn read(self) -> Self::Item; } fn erase<T: Read>(value: T::Item) -> Marker { value }",
            true,
        ),
        ("fn accept(value: PartialEq) {}", false),
        ("fn accept(value: Eq) {}", false),
        (
            "trait Source { type Item; fn read(self) -> Self::Item; } fn get<T>(source: Source<Item = T>) -> T { source.read() }",
            true,
        ),
        (
            "trait View { fn clone(self) -> Self; } struct Holder { val view: View }",
            false,
        ),
        (
            "trait View { fn clone(self) -> Self; } enum Holder { Some(View) }",
            false,
        ),
    ] {
        let analysis =
            analyze_with_standard(&SourceFile::new("structural-trait.kgr", source)).unwrap();
        assert_eq!(
            analysis.diagnostics().is_empty(),
            accepted,
            "{source}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), accepted, "{source}");
    }
}

#[test]
fn default_self_interface_conversion_requires_the_owning_bound_and_output() {
    let source = SourceFile::new(
        "default-self-interface.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/default-self-interface.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    let rejected: Vec<_> = analysis
        .diagnostics()
        .iter()
        .map(|diagnostic| match &diagnostic.kind {
            DiagnosticKind::AssignmentTypeMismatch { expected, found } if found == "Self" => {
                expected.as_str()
            }
            other => panic!("unexpected diagnostic: {other:?}"),
        })
        .collect();
    assert_eq!(rejected, ["Reader<R, Item = i32>", "Other"]);

    let facts = analysis.facts();
    let conversions: Vec<_> = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter_map(|(id, _)| facts.typed.type_table.interface_coercion(id))
        .collect();
    assert_eq!(conversions.len(), 2);
    let own = conversions
        .iter()
        .find(|c| matches!((c.concrete_type).kind(), TyKind::SelfType(_)))
        .unwrap();
    let peer = conversions
        .iter()
        .find(|c| matches!((c.concrete_type).kind(), TyKind::Projection { .. }))
        .unwrap();
    assert_eq!(
        own.interface_type.associated_types.values().next().unwrap(),
        peer.interface_type
            .associated_types
            .values()
            .next()
            .unwrap()
    );
    assert!(
        matches!(&peer.implementation, ResolvedInterfaceImplementation::Bound { interface } if interface == &peer.interface_type)
    );
    assert_eq!(
        own.concrete_type,
        Ty::self_type(own.interface_type.declaration.clone())
    );
    assert!(
        matches!(&own.implementation, ResolvedInterfaceImplementation::Bound { interface } if interface == &own.interface_type)
    );
}

#[test]
fn implementation_headers_use_complete_protocol_evidence() {
    for (argument, valid) in [
        ("Key", true),
        ("(Key, i32)", true),
        ("[Key]", true),
        ("Missing", false),
    ] {
        let source = SourceFile::new(
            "header-bounds.kgr",
            format!(
                r#"
struct Key {{}}
impl PartialEq for Key {{ fn eq(self, other: Self) -> bool {{ true }} }}
struct Missing {{}}
trait Use<T: PartialEq> {{ fn get(self) -> i32; }}
struct C {{}}
impl Use<{argument}> for C {{ fn get(self) -> i32 {{ 42 }} }}
fn main() -> i32 {{ C {{}}.get() }}
"#
            ),
        );
        let result = analyze_with_standard(&source).unwrap();
        if valid {
            result
                .into_checked()
                .expect("complete applicable implementation");
        } else {
            assert!(
                result.diagnostics().iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::GenericBoundNotSatisfied { .. }
                )),
                "{:?}",
                result.diagnostics()
            );
        }
    }
}

#[test]
fn dynamic_associated_bounds_cannot_retain_erased_self() {
    for (bound, valid) in [("i32", true), ("Self", false)] {
        let source = SourceFile::new(
            "associated-dynamic.kgr",
            format!(
                r#"
trait Related<T> {{}}
impl<T> Related<T> for i32 {{}}
trait Read {{ type Item: Related<{bound}>; fn read(self) -> Self::Item; }}
struct Reader {{}}
impl Read for Reader {{ type Item = i32; fn read(self) -> i32 {{ 42 }} }}
fn main() -> i32 {{ val view: Read<Item = i32> = Reader {{}}; view.read() }}
"#
            ),
        );
        let result = analyze_with_standard(&source).unwrap();
        if valid {
            result
                .into_checked()
                .expect("receiver-independent associated bound");
        } else {
            assert!(
                result.diagnostics().iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::InvalidInterfaceType { .. }
                )),
                "{:?}",
                result.diagnostics()
            );
        }
    }
}

#[test]
fn associated_impl_bounds_require_the_concrete_self_receiver() {
    for (receiver, valid) in [("Reader", true), ("Other", false)] {
        let source = SourceFile::new(
            "associated-impl-self.kgr",
            format!(
                r#"
trait Related<T> {{}}
trait Read {{ type Item: Related<Self>; }}
struct Reader {{}}
struct Other {{}}
struct Item {{}}
impl Related<{receiver}> for Item {{}}
impl Read for Reader {{ type Item = Item; }}
fn main() {{}}
"#
            ),
        );
        let result = analyze_with_standard(&source).unwrap();
        if valid {
            result.into_checked().expect("Item: Related<Reader>");
        } else {
            assert!(
                result.diagnostics().iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::InvalidAssociatedType { .. }
                )),
                "{:?}",
                result.diagnostics()
            );
        }
    }
}

#[test]
fn method_and_call_obligations_require_independent_evidence() {
    let source = SourceFile::new(
        "generic-requirements.kgr",
        include_str!("../../../tests/fixtures/typeck/traits/generic-requirements.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    let diagnostics = analysis.diagnostics();
    assert_eq!(diagnostics.len(), 5, "{diagnostics:?}");
    for (receiver, missing) in [("Exact", "Other"), ("Narrow", "Marker")] {
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| matches!(&diagnostic.kind,
                    DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
                        if type_name == receiver && trait_name == missing
                )),
            "{diagnostics:?}"
        );
    }
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| matches!(&diagnostic.kind,
                DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
                    if type_name == "!" && trait_name == "Marker"
            ))
            .count(),
        2,
        "{diagnostics:?}"
    );
    assert!(diagnostics.iter().any(|diagnostic| matches!(
        &diagnostic.kind,
        DiagnosticKind::TraitMethodMismatch { trait_name, method_name, reason }
            if trait_name == "Service" && method_name == "consume" && reason == "generic bound differs"
    )), "{diagnostics:?}");
    assert!(analysis.into_codegen().is_err());
}
