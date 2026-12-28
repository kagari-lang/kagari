use crate::{
    resolver::resolved::ResolvedName, tests::analyze_with_standard, typeck::table::CallTarget,
};
use kagari_hir::hir::{expr::ExprKind, ids::BodyOwner};
use kagari_source::{
    diagnostic::{DiagnosticKind, Evidence},
    source::SourceFile,
};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn unit_paths_share_struct_application_and_later_constraints() {
    let source = SourceFile::new(
        "unit_inference.kgr",
        include_str!("../../../../tests/fixtures/analysis/unit_inference.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let checked = analysis.into_codegen().unwrap();
    let table = &checked.typed.type_table;
    let module = &checked.lowered.module;
    let mut paths = Vec::new();
    for (id, expr) in module.nodes.expressions() {
        match expr.kind {
            ExprKind::Name { path } if path.names(&module.nodes).single_name() == Some("Tag") => {
                let span = module.expr_span(id);
                paths.push(&source.text()[span.start..span.end]);
                assert_eq!(
                    checked.names.expr_resolution(id),
                    Some(ResolvedName::UnitConstructor(
                        table.struct_init(id).unwrap().structure.clone()
                    ))
                );
                assert!(table.call_resolution(id).is_none());
            }
            ExprKind::StructInit { .. } => {}
            _ => continue,
        }
        let init = table.struct_init(id).unwrap();
        assert_eq!(init.structure.name(), Some("Tag"));
        assert!(init.fields.is_empty() && init.base_fields.is_empty());
        let TyKind::ValueStruct(tag) = table.expr_type(id).unwrap().into_kind() else {
            panic!("expected a value struct");
        };
        assert_eq!(tag.declaration, init.structure);
        assert_eq!(tag.arguments, [Ty::builtin(BuiltinType::I32)]);
    }
    paths.sort_unstable();
    assert_eq!(paths, ["Tag", "Tag", "Tag", "Tag::<_>", "Tag::<i32>"]);
}

#[test]
fn unit_calls_use_the_constructed_receiver_but_type_aliases_allow_parameters() {
    let source = SourceFile::new(
        "unit_callable.kgr",
        include_str!("../../../../tests/fixtures/analysis/unit_callable.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let checked = analysis.into_codegen().unwrap();
    let table = &checked.typed.type_table;
    let mut receivers = Vec::new();
    for (id, expr) in checked.lowered.module.nodes.expressions() {
        let ExprKind::Call { callee, .. } = expr.kind else {
            continue;
        };
        let call = table.call_resolution(id).unwrap();
        assert_eq!(call.receiver, Some(callee));
        assert!(table.struct_init(id).is_none());
        match call.target {
            CallTarget::TraitMethod { interface, method } => {
                assert_eq!(interface.declaration.name(), Some("Fn"));
                assert_eq!(method.name(), Some("call"));
                let init = table.struct_init(callee).unwrap();
                receivers.push(init.structure.name().unwrap());
                assert_eq!(table.expr_type(id), Some(Ty::builtin(BuiltinType::I32)));
            }
            CallTarget::Value => {
                assert!(table.struct_init(callee).is_none());
                assert!(matches!(
                    checked.names.expr_resolution(callee),
                    Some(ResolvedName::Param(_))
                ));
                assert_eq!(table.expr_type(id), Some(Ty::builtin(BuiltinType::Bool)));
                receivers.push("parameter");
            }
            other => panic!("unexpected call {other:?}"),
        }
    }
    receivers.sort_unstable();
    assert_eq!(
        receivers,
        ["Generic", "Generic", "Token", "Token", "parameter"]
    );
}

#[test]
fn explicit_bindings_report_visible_constructors_once_in_the_declaring_body() {
    let source = SourceFile::new(
        "conflicts.kgr",
        include_str!("../../../../tests/fixtures/analysis/unit_callable/conflicts.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let mut sites = Vec::new();
    for diagnostic in analysis.diagnostics() {
        let DiagnosticKind::DuplicateDeclaration { name } = &diagnostic.kind else {
            panic!("unexpected {diagnostic:?}");
        };
        let Some(Evidence::Member(target)) = diagnostic.evidence.as_deref() else {
            panic!("missing constructor for {name}");
        };
        let span = diagnostic.span.unwrap();
        assert_eq!(&source.text()[span.start..span.end], name);
        sites.push((name.as_str(), target.name().unwrap()));
    }
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            ("None", "None"),
            ("Some", "Some"),
            ("Token", "Token"),
            ("field", "Named")
        ]
    );
    for function in &module.headers.functions {
        let owner = BodyOwner::Function(function.id);
        let body = facts.typed.type_table.detached_body(owner).unwrap();
        if function.name == "conflicts" {
            assert!(!body.is_valid());
            assert_eq!(body.diagnostics().len(), sites.len());
            for (name, _) in &sites {
                assert!(
                    facts
                        .names
                        .root_users(name, NameNamespace::Value)
                        .contains(&owner)
                );
            }
        } else {
            assert!(body.is_valid(), "{}", function.name);
            assert!(body.diagnostics().is_empty());
            if function.name == "ordinary" {
                assert_eq!(
                    facts.names.root_users("fresh", NameNamespace::Value),
                    &[owner]
                );
            }
        }
    }
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn unit_diagnostics_reject_invalid_applications_and_non_value_uses() {
    let source = SourceFile::new(
        "unit_diagnostics.kgr",
        include_str!("../../../../tests/fixtures/analysis/unit_diagnostics.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let (unknown, _) = module
        .nodes
        .expressions()
        .find(|(id, _)| {
            let span = module.expr_span(*id);
            &source.text()[span.start..span.end] == "Tag::<Missing>"
        })
        .unwrap();
    let recovery = facts.typed.type_table.expr_type(unknown).unwrap();
    assert!(
        matches!(recovery.kind(), TyKind::Struct(tag) if tag.arguments == [Ty::error()]),
        "{recovery:?}"
    );
    let callee = module
        .nodes
        .expressions()
        .find_map(|(id, expr)| {
            let ExprKind::Call { callee, .. } = expr.kind else {
                return None;
            };
            let span = module.expr_span(id);
            (&source.text()[span.start..span.end] == "(Tag::<i32>)::<bool>()").then_some(callee)
        })
        .unwrap();
    assert!(
        matches!(facts.typed.type_table.expr_type(callee).unwrap().kind(),
        TyKind::Struct(tag) if tag.arguments == [Ty::builtin(BuiltinType::I32)])
    );
    let mut sites = Vec::new();
    for diagnostic in analysis.diagnostics() {
        let span = diagnostic.span.unwrap();
        let site = &source.text()[span.start..span.end];
        let kind = match &diagnostic.kind {
            DiagnosticKind::CannotInferGenericArgument {
                function_name,
                parameter,
            } if function_name == "Tag" && parameter == "T" => "inference",
            DiagnosticKind::UnknownTypeAnnotation { type_name } if type_name == "Missing" => {
                "unknown"
            }
            DiagnosticKind::InvalidStructInitializer { reason, .. }
                if reason.contains("positional") =>
            {
                "positional"
            }
            DiagnosticKind::AssignmentTypeMismatch { expected, found }
                if expected == "Other" && found == "Token" =>
            {
                "nominal"
            }
            DiagnosticKind::AssignmentTypeMismatch { expected, found }
                if expected == "Tag<bool>" && found == "Tag<i32>" =>
            {
                "argument"
            }
            DiagnosticKind::InvalidStructInitializer { reason, .. }
                if reason.starts_with("expected ") =>
            {
                "arity"
            }
            DiagnosticKind::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } if type_name == "f32" && trait_name == "Eq" => "bound",
            DiagnosticKind::UnknownName { name } if name == "Alias" => "alias",
            DiagnosticKind::InvalidStructInitializer {
                struct_name,
                reason,
            } if matches!(struct_name.as_str(), "Token" | "Other")
                && reason.contains("omit `()`")
                && reason.contains("Fn<()>") =>
            {
                "call"
            }
            DiagnosticKind::RepeatedConstructorTypeArguments => "repeated",
            DiagnosticKind::CallArityMismatch {
                function_name,
                expected: 1,
                found: 2,
            } if function_name == "callable" => "extra",
            DiagnosticKind::CallArityMismatch {
                function_name,
                expected: 1,
                found: 0,
            } if function_name == "callable" => "missing",
            DiagnosticKind::InvalidAssignmentTarget { reason }
                if reason.contains("constructor") =>
            {
                "place"
            }
            other => panic!("{site}: unexpected {other:?}; {:?}", analysis.diagnostics()),
        };
        sites.push((kind, site));
    }
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            ("alias", "Alias"),
            ("argument", "Tag::<i32>"),
            ("arity", "Pair::<i32>"),
            ("arity", "Token::<bool>"),
            ("bound", "Tag::<f32>"),
            ("bound", "Tag<f32>"),
            ("call", "(Token)()"),
            ("call", "Other()"),
            ("call", "Token()"),
            ("extra", "Other"),
            ("inference", "Tag"),
            ("inference", "Tag::<_>"),
            ("missing", "saved"),
            ("nominal", "Token"),
            ("place", "Token"),
            ("positional", "Tag::<i32, Item = bool>"),
            ("repeated", "bool"),
            ("unknown", "Missing"),
        ]
    );
    assert!(analysis.into_codegen().is_err());
}
