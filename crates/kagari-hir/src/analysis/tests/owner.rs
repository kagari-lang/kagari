use crate::analysis::*;
use crate::{
    hir::{
        expr::{ExprKind, LoweredExpr},
        ids::{BodyOwner, ExprId, FunctionId, HirOwner, ParamId},
        nodes::storage::BodyBuilder,
        stmt::StmtKind,
    },
    resolver::{collect::resolve_names, resolved::ResolvedName},
    types::TypeId,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::scalar::BuiltinType;

#[test]
fn lowering_records_owners_for_interleaved_functions_and_constants() {
    let text = include_str!("../../../tests/fixtures/analysis/parameter_owners.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("owners.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = AnalysisDatabase::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = snapshot.file(id).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let facts = file.result().facts();
    let module = &facts.lowered.module;
    for function in &module.headers.functions {
        let expected = HirOwner::Body(BodyOwner::Function(function.id));
        assert_eq!(module.function_body(function.id).unwrap().owner(), expected);
        for (index, parameter) in function.params.iter().enumerate() {
            assert_eq!(parameter.id.index(), index);
            assert!(std::ptr::eq(module.parameter(parameter.id), parameter));
            let span = facts
                .lowered
                .module
                .parameter_site(parameter.id)
                .name_or_full();
            assert_eq!(&text[span.start..span.end], parameter.name);
            assert_eq!(parameter.id.owner(), expected);
            assert_eq!(parameter.ty.owner(), HirOwner::Declaration);
        }
        for statement in module
            .block(module.function_body(function.id).unwrap())
            .statements()
        {
            assert_eq!(statement.owner(), expected);
            match &module.stmt(statement).kind {
                StmtKind::Binding {
                    pattern,
                    initializer,
                    ..
                } => {
                    assert_eq!(pattern.owner(), expected);
                    module
                        .nodes
                        .try_for_each_pattern_binding(*pattern, |local, _| {
                            assert_eq!(local.owner(), expected);
                            Ok::<_, ()>(())
                        })
                        .unwrap();
                    assert_eq!(initializer.owner(), expected);
                }
                StmtKind::Assign { target, value, .. } => {
                    assert_eq!(target.owner(), expected);
                    assert_eq!(value.owner(), expected);
                }
                _ => {}
            }
        }
    }
    let left = module.headers.functions[0].params[0].id;
    let right = module.headers.functions[1].params[0].id;
    assert_eq!((left.index(), right.index()), (0, 0));
    assert_ne!(left, right);
    assert_eq!(module.parameter(left).name, "x");
    assert_eq!(module.parameter(right).name, "flag");
    assert_eq!(
        facts
            .typed
            .type_table
            .type_ref(module.parameter(left).ty)
            .map(|record| &record.ty),
        Some(&TypeId::Builtin(BuiltinType::I32))
    );
    assert_eq!(
        facts
            .typed
            .type_table
            .type_ref(module.parameter(right).ty)
            .map(|record| &record.ty),
        Some(&TypeId::Builtin(BuiltinType::Bool))
    );
    let constant = &module.headers.consts[0];
    assert_eq!(
        module.const_initializer(constant.id).owner(),
        HirOwner::Body(BodyOwner::Const(constant.id))
    );
    assert_eq!(constant.ty.unwrap().owner(), HirOwner::Declaration);
    for (expr, _) in module.nodes.expressions() {
        assert_ne!(expr.owner(), HirOwner::Declaration);
    }
    for binding in facts.names.bindings() {
        let owner = match binding.resolved {
            ResolvedName::Param(id) => id.owner(),
            ResolvedName::Local(id) => id.owner(),
            _ => panic!("body binding"),
        };
        assert_eq!(owner, HirOwner::Body(binding.owner));
        assert!(std::ptr::eq(
            facts.names.binding(&binding.resolved).unwrap(),
            binding
        ));
    }
}

#[test]
fn implicit_receiver_shares_declaration_type_without_losing_method_ownership() {
    let text = include_str!("../../../tests/fixtures/lower/receiver_recovery.kgr");
    let lowered = crate::lower::lower_module(&SourceFile::new("receiver.kgr", text));
    let implementation = &lowered.module.headers.impls[0];
    let method = lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.id == implementation.methods[0].function)
        .unwrap();
    for function in &lowered.module.headers.functions {
        for (index, parameter) in function.params.iter().enumerate() {
            assert_eq!(parameter.id.index(), index);
            assert!(std::ptr::eq(
                lowered.module.parameter(parameter.id),
                parameter
            ));
            let span = lowered.module.parameter_site(parameter.id).name_or_full();
            assert_eq!(&text[span.start..span.end], parameter.name);
        }
    }
    assert_eq!(method.params[0].name, "self");
    assert_eq!(method.params[1].name, "value");
    assert_eq!(method.params[0].ty, implementation.for_type.unwrap());
    assert_eq!(method.params[0].ty.owner(), HirOwner::Declaration);
    assert_eq!(
        method.params[0].id.owner(),
        HirOwner::Body(BodyOwner::Function(method.id))
    );
    let missing = lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "missing")
        .unwrap();
    assert_eq!(missing.params[0].ty.owner(), HirOwner::Declaration);
    assert!(lowered.module.nodes.expressions().any(|(id, data)| {
        matches!(data.kind, ExprKind::Missing)
            && id.owner() == HirOwner::Body(BodyOwner::Function(missing.id))
    }));
    // Synthetic/missing source ranges do not decide ownership.
    let names = resolve_names(&lowered).unwrap();
    assert!(names.facts().bindings().next().is_some());
}

#[test]
#[should_panic(expected = "foreign or invalid HIR expression child: exprs")]
fn expression_storage_rejects_cross_body_edges_even_inside_the_same_arena() {
    let lowered = crate::lower::lower_module(&SourceFile::new(
        "edges.kgr",
        "fn first() -> i32 { 1 } fn second() -> i32 { 2 }",
    ));
    let first = lowered
        .module
        .function_body(lowered.module.headers.functions[0].id)
        .unwrap();
    let second = lowered
        .module
        .function_body(lowered.module.headers.functions[1].id)
        .unwrap();
    assert_eq!(first.arena(), second.arena());
    assert_ne!(first.owner(), second.owner());
    let other_expr = lowered.module.block(second).tail_expr().unwrap();
    let span = lowered.module.block_span(first);
    let mut builder = BodyBuilder::new(
        first.arena(),
        BodyOwner::Function(lowered.module.headers.functions[0].id),
    );
    let own_expr = builder.alloc_expr(span, LoweredExpr::Missing);
    assert_eq!(own_expr.index(), other_expr.index());
    builder.alloc_expr(span, LoweredExpr::Tuple(smallvec::smallvec![other_expr]));
}

#[test]
fn owner_relative_slots_use_the_matching_body_and_parameter_lists() {
    let lowered = crate::lower::lower_module(&SourceFile::new(
        "tags.kgr",
        include_str!("../../../tests/fixtures/analysis/parameter_lookup.kgr"),
    ));
    let first = lowered
        .module
        .function_body(lowered.module.headers.functions[0].id)
        .unwrap();
    let second = lowered
        .module
        .function_body(lowered.module.headers.functions[1].id)
        .unwrap();
    assert_eq!(first.index(), second.index());
    assert_ne!(first, second);
    assert_ne!(
        lowered.module.block_span(first),
        lowered.module.block_span(second)
    );
    let expr = lowered.module.block(first).tail_expr().unwrap();
    let no_body = HirOwner::Body(BodyOwner::Function(FunctionId::new(
        lowered.module.headers.functions.len(),
    )));
    let invalid = ExprId::new(expr.arena(), no_body, expr.index());
    assert!(std::panic::catch_unwind(|| lowered.module.expr(invalid)).is_err());
    assert!(std::panic::catch_unwind(|| lowered.module.expr_span(invalid)).is_err());

    let module = &lowered.module;
    let parameter = module.headers.functions[0].params[0].id;
    let other = module.headers.functions[1].params[0].id;
    assert_eq!((parameter.index(), other.index()), (0, 0));
    assert_eq!(module.parameter(parameter).name, "x");
    assert_eq!(module.parameter(other).name, "flag");
    for invalid in [
        ParamId::new(parameter.arena(), HirOwner::Declaration, 0),
        ParamId::new(
            parameter.arena(),
            HirOwner::Body(BodyOwner::Const(module.headers.consts[0].id)),
            0,
        ),
        ParamId::new(
            parameter.arena(),
            HirOwner::Body(BodyOwner::Function(FunctionId::new(
                module.headers.functions.len(),
            ))),
            0,
        ),
        ParamId::new(parameter.arena(), second.owner(), 1),
        ParamId::new(
            parameter.arena(),
            HirOwner::Body(BodyOwner::Function(module.headers.functions[2].id)),
            0,
        ),
    ] {
        assert!(
            std::panic::catch_unwind(|| module.parameter(invalid)).is_err(),
            "{invalid:?}"
        );
        assert!(
            std::panic::catch_unwind(|| lowered.module.parameter_site(invalid).name_or_full())
                .is_err(),
            "{invalid:?}"
        );
    }
    let mut corrupted = module.clone();
    corrupted.headers.functions[0].params.swap(0, 1);
    assert!(std::panic::catch_unwind(|| corrupted.parameter(parameter)).is_err());
    let mut corrupted = module.clone();
    corrupted.headers.functions.swap(0, 1);
    assert!(std::panic::catch_unwind(|| corrupted.parameter(parameter)).is_err());
}
