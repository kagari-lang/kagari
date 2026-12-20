use super::{CheckedSourceModule, SourceInputError};
use crate::{
    CheckedAnalysis,
    compile_input::body::{BodyKey, BodyRoot, CheckedBodyInput, bindings::BindingId},
    db::SemanticDb,
    program::ProgramCheckError,
    resolver::resolved::ResolvedName,
    semantic::signatures::{BodySignatures, FunctionImplementation},
    typeck::table::CallTarget,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{BodyOwner, FunctionId, HirOwner},
    item::{Item, function::FunctionImplementation as HirImplementation},
    stmt::StmtKind,
};
use kagari_hir::test_support::param_id;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{ptr, sync::Arc};

#[test]
fn provider_structs_have_checked_headers_but_no_script_constructor() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let mut database = SemanticDb::default();
    let marker = include_str!("../../../tests/fixtures/analysis/provider-structs.kgr");
    let file = sources
        .set("marker.kgr", marker.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let modules = CheckedSourceModule::for_program(&checked, &cancel).unwrap();
    let module = modules
        .iter()
        .find(|module| module.source().id() == file)
        .unwrap();
    let [player, cell] = module.headers().native_types.as_slice() else {
        panic!("expected one Host and one Native header");
    };
    assert!(player.is_host);
    assert_eq!(player.name, "Player");
    assert!(!cell.is_host);
    assert_eq!(cell.name, "Cell");

    let literals = include_str!("../../../tests/fixtures/analysis/provider-struct-literals.kgr");
    sources
        .set("marker.kgr", literals.into(), SourceLayer::Overlay)
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let Err(ProgramCheckError::Diagnostics(errors)) = snapshot.check_program(file, &cancel) else {
        panic!("neither declaration may acquire a script constructor");
    };
    let expected = [
        ("Player", "Player {}", Some("host struct")),
        ("Cell", "Cell {}", Some("native struct")),
        ("CellAlias", "CellAlias {}", Some("native struct")),
        ("Id", "Id::<Player> {}", Some("host struct")),
        ("Id", "Id::<Cell> {}", Some("native struct")),
        ("Id", "Id {}", None),
    ];
    assert_eq!(errors.len(), expected.len(), "{errors:?}");
    for (name, literal, provider_kind) in expected {
        let error = errors
            .iter()
            .find(|error| {
                error.file == file
                    && error
                        .diagnostic
                        .span
                        .is_some_and(|span| literals.get(span.start..span.end) == Some(literal))
            })
            .unwrap_or_else(|| panic!("missing diagnostic at `{literal}`: {errors:?}"));
        let reason = match provider_kind {
            Some(kind) => format!("a `{kind}` cannot be constructed with a struct literal"),
            None => "unknown struct".to_owned(),
        };
        assert_eq!(
            error.diagnostic.kind,
            DiagnosticKind::InvalidStructInitializer {
                struct_name: name.to_owned(),
                reason,
            },
            "{literal}"
        );
    }
}

#[test]
fn checked_bodies_keep_owner_arena_and_completion_evidence_together() {
    let text = include_str!("../../../tests/fixtures/analysis/checked_parameters.kgr");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("input.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut database = SemanticDb::default();
    let snapshot = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let program = snapshot.check_program(file, &Default::default()).unwrap();
    let modules = CheckedSourceModule::for_program(&program, &Default::default()).unwrap();
    assert_eq!(modules.len(), program.modules().len());
    assert!(
        modules
            .iter()
            .zip(program.modules())
            .all(|(view, analysis)| { ptr::eq(view.checked_analysis(), analysis) })
    );
    let module = modules
        .iter()
        .find(|module| module.source().id() == file)
        .unwrap();
    let headers = module.headers();
    let initializer = module
        .static_initializer_span(headers.statics[0].id)
        .unwrap();
    assert_eq!(
        &module.source().text()[initializer.start..initializer.end],
        "N"
    );

    let constant = module
        .environment()
        .local_constant(headers.consts[0].id)
        .unwrap();
    assert_eq!(constant.ty, &Ty::builtin(BuiltinType::I32));
    let header = &headers.impls[0];
    assert!(header.methods.is_empty());
    let implementation = module.implementation(header.id).unwrap();
    assert!(implementation.interface.is_none());
    assert_eq!(implementation.generic_params.len(), 1);
    let parameter = Ty::parameter((implementation.generic_params[0]).identity());
    assert_eq!(implementation.bounds[&parameter].len(), 1);
    let TyKind::Struct(receiver) = implementation.receiver.kind() else {
        panic!("inherent receiver");
    };
    assert_eq!(receiver.arguments, [parameter]);
    let alias = &headers.type_aliases[0];
    let declaration = module
        .environment()
        .definition(ResolvedName::TypeAlias(alias.id))
        .unwrap();
    let template = module
        .environment()
        .declarations()
        .imported_types()
        .alias(declaration)
        .unwrap();
    assert!(matches!((template.target).kind(), TyKind::Struct(_)));
    let span = module.declaration_span(Item::TypeAlias(alias.id)).unwrap();
    assert_eq!(
        &module.source().text()[span.start..span.end],
        "type Alias<T> = Box<T>;"
    );
    assert!(
        module
            .declaration_span(Item::Function(FunctionId::new(u32::MAX as usize)))
            .is_none()
    );
    let bodies = module.bodies().collect::<Vec<_>>();
    assert_eq!(bodies.len(), 4, "two functions and two initializer owners");
    for (owner, expected) in [
        (BodyOwner::Const(headers.consts[0].id), "2"),
        (BodyOwner::Static(headers.statics[0].id), "N"),
    ] {
        let body = module.body_for(owner).unwrap();
        let BodyRoot::Expression(root) = body.root() else {
            panic!("initializer expression");
        };
        assert_eq!(root.owner(), HirOwner::Body(owner));
        let span = body.expression_span(root).unwrap();
        assert_eq!(&text[span.start..span.end], expected);
    }
    let first_function = module
        .environment()
        .signatures()
        .functions()
        .iter()
        .find(|function| function.name == "first")
        .unwrap();
    let first = bodies
        .iter()
        .find(|body| body.key().owner == BodyOwner::Function(first_function.id))
        .copied()
        .unwrap();
    assert_eq!(
        module
            .body_for(BodyOwner::Function(first_function.id))
            .unwrap()
            .key(),
        first.key()
    );
    let BodyRoot::Block(root) = first.root() else {
        panic!("function block")
    };
    let root_span = first.block_span(root).unwrap();
    assert_eq!(
        &text[root_span.start..root_span.end],
        "{\n    second(false);\n    val wrap = || ();\n    wrap();\n    3\n}"
    );
    let first_block = first.block(root).unwrap();
    let statement = first_block.statements().next().unwrap();
    let StmtKind::Expr(call_site) = first.statement(statement).unwrap().kind else {
        panic!("the first statement calls a sibling function");
    };
    assert_eq!(call_site.owner(), statement.owner());
    assert_eq!(call_site.arena(), statement.arena());
    let binding = first_block.statements().nth(1).unwrap();
    let StmtKind::Binding {
        initializer: closure,
        ..
    } = first.statement(binding).unwrap().kind
    else {
        panic!("closure binding");
    };
    let ExprKind::Closure { body: nested, .. } = first.expression(closure).unwrap().kind else {
        panic!("closure expression");
    };
    let selected = first.closure(closure).unwrap();
    assert_eq!(selected.root(), BodyRoot::Expression(nested));
    let span = selected.expression_span(nested).unwrap();
    assert_eq!(&text[span.start..span.end], "()");
    assert_eq!(
        selected.key(),
        BodyKey {
            closure: Some(closure),
            ..first.key()
        }
    );
    assert_eq!(module.body(selected.key()).unwrap().root(), selected.root());
    assert!(first.closure(nested).is_none());
    assert_eq!(first.root(), BodyRoot::Block(root));
    let value = first_block.tail_expr().unwrap();
    assert_eq!(
        first.expression_facts(value).unwrap().ty,
        Some(Ty::builtin(BuiltinType::I32))
    );
    let span = first.expression_span(value).unwrap();
    assert_eq!(&module.source().text()[span.start..span.end], "3");
    assert_eq!(
        first
            .completion()
            .match_arm_can_continue(value, 0, &Default::default()),
        Ok(None),
        "a literal is not a match expression"
    );
    let second = bodies
        .iter()
        .find(|body| {
            body.enclosing_signature()
                .is_some_and(|signature| signature.name == "second")
        })
        .copied()
        .unwrap();
    let parameter = first_function.params[0].id;
    let other_parameter = second.enclosing_signature().unwrap().params[0].id;
    assert_eq!((parameter.index(), other_parameter.index()), (0, 0));
    assert_eq!(
        first.parameter_type(parameter),
        Some(&Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        second.parameter_type(other_parameter),
        Some(&Ty::builtin(BuiltinType::Bool))
    );
    let binding = first.binding(BindingId::Parameter(parameter)).unwrap();
    assert_eq!(binding.span.start, text.find("value: i32").unwrap());
    assert_eq!(&text[binding.span.start..binding.span.end], "value");
    for invalid in [
        other_parameter,
        param_id(parameter.arena(), parameter.owner(), 1),
        param_id(parameter.arena(), HirOwner::Declaration, 0),
    ] {
        assert!(first.parameter_type(invalid).is_none());
        assert!(first.binding(BindingId::Parameter(invalid)).is_none());
    }
    assert!(second.parameter_type(parameter).is_none());
    let BodyRoot::Block(second_root) = second.root() else {
        panic!("function block")
    };
    assert_eq!(root.index(), second_root.index());
    assert_ne!(root, second_root);
    assert!(first.block(second_root).is_none());
    assert!(first.block_span(second_root).is_none());
    assert!(second.block(root).is_none());
    assert!(second.block_span(root).is_none());
    assert!(second.statement(statement).is_none());
    assert!(second.statement_span(statement).is_none());
    let matching = second.block(second_root).unwrap().tail_expr().unwrap();
    let mut completion = second.completion();
    assert_eq!(
        completion.match_arm_can_continue(matching, 0, &Default::default()),
        Ok(Some(false))
    );
    assert_eq!(
        completion.match_arm_can_continue(matching, 2, &Default::default()),
        Ok(None),
        "the match has only two source arms"
    );
    assert_eq!(
        first
            .completion()
            .match_arm_can_continue(matching, 0, &Default::default()),
        Ok(None),
        "another body's match is not owned by this query"
    );
    for other in &bodies {
        if other.key() != first.key() {
            assert!(other.expression(value).is_none());
            assert!(other.expression_span(value).is_none());
            assert!(other.expression_facts(value).is_none());
        }
    }
    let requirement = module
        .environment()
        .signatures()
        .functions()
        .iter()
        .find(|function| function.name == "read")
        .unwrap();
    assert!(matches!(
        requirement.implementation,
        FunctionImplementation::Required
    ));
    assert!(
        bodies
            .iter()
            .all(|body| body.key().owner != BodyOwner::Function(requirement.id))
    );

    let rootless = BodyOwner::Function(requirement.id);
    assert_eq!(
        CheckedBodyInput::new(module.checked_analysis(), rootless).err(),
        Some(SourceInputError::InvalidBody {
            key: BodyKey::for_owner(module.checked_analysis(), rootless),
            reason: "missing or mismatched declaration body root",
        }),
    );

    sources
        .set(
            "input.kgr",
            text.replace("first(value: i32) -> i32", "first(value: i64) -> i64"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let newer = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let newer_program = newer.check_program(file, &Default::default()).unwrap();
    let old_unit = *program.root().names.items.source_unit().unwrap();
    assert!(newer_program.source_module(old_unit).is_none());
    let newer_modules =
        CheckedSourceModule::for_program(&newer_program, &Default::default()).unwrap();
    let newer_module = newer_modules
        .iter()
        .find(|module| module.source().id() == file)
        .unwrap();
    assert_eq!(
        first
            .environment()
            .signatures()
            .function(first_function.id)
            .unwrap()
            .return_type,
        Ty::builtin(BuiltinType::I32),
    );
    let newer_first = newer_module
        .bodies()
        .find(|body| body.key().owner == first.key().owner)
        .unwrap();
    assert_eq!(
        newer_first
            .environment()
            .signatures()
            .function(first_function.id)
            .unwrap()
            .return_type,
        Ty::builtin(BuiltinType::I64),
    );
    assert!(newer_module.body(first.key()).is_none());
    assert!(newer_first.parameter_type(parameter).is_none());
    assert!(
        newer_first
            .binding(BindingId::Parameter(parameter))
            .is_none()
    );
    let newer_parameter = newer_first.enclosing_signature().unwrap().params[0].id;
    assert_eq!(
        newer_first.parameter_type(newer_parameter),
        Some(&Ty::builtin(BuiltinType::I64))
    );
    assert_eq!(
        first.parameter_type(parameter),
        Some(&Ty::builtin(BuiltinType::I32))
    );
    for body in newer_module.bodies() {
        assert!(body.expression(value).is_none());
        assert_eq!(
            body.completion()
                .match_arm_can_continue(matching, 0, &Default::default()),
            Ok(None),
            "the match belongs to the older arena"
        );
    }
    assert_eq!(value.owner(), HirOwner::Body(first.key().owner));
    assert_eq!(
        first.expression_facts(value).unwrap().ty,
        Some(Ty::builtin(BuiltinType::I32))
    );

    // A separate analysis of the same lowering must not accept a key to these facts.
    let cancel = CancellationToken::default();
    let root = program.root();
    let contains = program.definition_scope_from(root, &cancel).unwrap();
    let mut rechecked = root.to_unverified();
    rechecked.declarations =
        rechecked
            .declarations
            .with_bindings(&rechecked.lowered, &rechecked.names, &cancel);
    let parameter_name = ResolvedName::Param(parameter);
    let old_binding = root.declarations.target(parameter_name.clone()).unwrap();
    let new_binding = rechecked.declarations.target(parameter_name).unwrap();
    assert_ne!(new_binding.id, old_binding.id);
    assert_eq!(new_binding.origin, old_binding.origin);
    assert_eq!(root.declarations.get(&old_binding.id), Some(old_binding));
    assert_eq!(
        rechecked.declarations.get(&new_binding.id),
        Some(new_binding)
    );
    assert!(rechecked.declarations.get(&old_binding.id).is_none());

    let rechecked = CheckedAnalysis::from_analyzed(&rechecked);
    let rechecked = CheckedSourceModule::check(&rechecked, &contains, None, true, &cancel).unwrap();
    let rechecked_key = rechecked.body_for(first.key().owner).unwrap().key();
    assert_ne!(rechecked_key.analysis, first.key().analysis);
    assert_eq!(
        BodyKey {
            analysis: first.key().analysis,
            ..rechecked_key
        },
        first.key()
    );
    assert!(rechecked.body(first.key()).is_none());

    // Only the selected target changes; the body and applied signature still match.
    let call = first.expression_facts(call_site).unwrap().call.unwrap();
    assert_eq!(
        call.target,
        CallTarget::Function(second.enclosing_signature().unwrap().id),
    );
    let absent = root
        .declarations
        .root()
        .unwrap()
        .child(DefinitionKind::Function, "absent", 0)
        .unwrap();
    assert!(!contains(&absent));
    let mut unbacked_call = root.to_unverified();
    let table = &mut unbacked_call.typed.type_table;
    table.insert_call(call_site, CallTarget::SourceFunction(absent), call.receiver);
    table.insert_type_arguments(call_site, call.type_arguments);
    table.insert_call_signature(call_site, call.signature.unwrap());
    let unbacked_call = CheckedAnalysis::from_analyzed(&unbacked_call);
    assert_eq!(
        CheckedSourceModule::check(&unbacked_call, &contains, None, true, &cancel).err(),
        Some(SourceInputError::InvalidModule(
            "definition reference or contract missing from checked scope",
        )),
    );

    // A bound is consumed separately from the callable's parameter and result types.
    let mut unbacked_bound = root.to_unverified();
    let signatures = root.typed.signatures();
    let mut functions = signatures.functions().to_vec();
    let function = functions
        .iter_mut()
        .find(|f| f.id == first_function.id)
        .unwrap();
    let mut constraint = implementation.bounds[&receiver.arguments[0]][0].clone();
    constraint.declaration = root
        .declarations
        .root()
        .unwrap()
        .child(DefinitionKind::Trait, "Absent", 0)
        .unwrap();
    assert!(!contains(&constraint.declaration));
    function
        .bounds
        .insert(Ty::builtin(BuiltinType::I32), vec![constraint]);
    unbacked_bound.typed.signatures = Arc::new(BodySignatures::new(
        functions.into_iter().collect(),
        signatures.statics().clone(),
    ));
    let unbacked_bound = CheckedAnalysis::from_analyzed(&unbacked_bound);
    assert_eq!(
        CheckedSourceModule::check(&unbacked_bound, &contains, None, true, &cancel).err(),
        Some(SourceInputError::InvalidModule(
            "definition reference or contract missing from checked scope",
        )),
    );

    // Simulate an internal producer dropping completion evidence after checking.
    let mut incomplete = program.root().to_unverified();
    incomplete.typed.type_table.set_body_validity(
        incomplete.lowered.module.nodes.arena(),
        BodyOwner::Function(first_function.id),
        false,
    );
    let incomplete = CheckedAnalysis::from_analyzed(&incomplete);
    assert_eq!(
        CheckedSourceModule::check(&incomplete, &contains, None, true, &cancel).err(),
        Some(SourceInputError::InvalidBody {
            key: first.key(),
            reason: "function has no positive completion evidence",
        }),
    );
    let mut inconsistent = root.to_unverified();
    Arc::make_mut(&mut inconsistent.lowered)
        .module
        .headers
        .functions[first_function.id.index()]
    .implementation = HirImplementation::Required;
    let inconsistent = CheckedAnalysis::from_analyzed(&inconsistent);
    assert_eq!(
        CheckedSourceModule::check(&inconsistent, &contains, None, true, &cancel).err(),
        Some(SourceInputError::InvalidModule(
            "function implementation and checked contract disagree"
        )),
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        completion
            .match_arm_can_continue(matching, 0, &cancelled)
            .is_err()
    );
    assert!(
        completion
            .match_arm_can_continue(matching, 2, &cancelled)
            .is_err()
    );
    assert!(matches!(
        CheckedSourceModule::for_program(&program, &cancelled),
        Err(SourceInputError::Cancelled)
    ));
}
