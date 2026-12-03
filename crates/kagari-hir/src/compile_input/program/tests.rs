use super::*;
use crate::{
    analysis::AnalysisDatabase,
    compile_input::body::{BodyRoot, bindings::BindingId},
    hir::ids::{FunctionId, HirOwner, ParamId},
    program::ProgramCheckError,
    resolver::resolved::ResolvedName,
    tests::{edit_source, with_foundation_sources},
    types::TypeId,
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    declaration::{
        FieldDef, TypeDef, TypeDefKind,
        host::{
            HostFieldPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{HostIndexSegmentDeclaration, HostPathSegmentDeclaration},
    },
    language::Protocol,
    scalar::BuiltinType,
    ty::{GenericParam, Ty},
    visibility::Visibility,
};
use std::sync::Arc;

#[test]
fn reserved_native_admission_uses_the_private_abi_not_packaged_source_bytes() {
    let input = with_foundation_sources(Default::default());
    let ops = input.module(&Protocol::Add.module()).unwrap();
    let cancel = Default::default();
    let mut database = AnalysisDatabase::default();
    for visibility in ["", "pub(crate) "] {
        let (source, replacement) = edit_source(&input, ops, |text| {
            let edited = text.replace(
                "native fn range_bound",
                &format!("{visibility}native fn range_bound"),
            );
            format!("// Independently captured source.\n{edited}")
        });
        let snapshot = database.snapshot(source, &cancel).unwrap();
        let checked = snapshot.check_program(replacement.id(), &cancel).unwrap();
        let result = CheckedCompilation::from_program(&checked, &cancel);
        if visibility.is_empty() {
            result.unwrap();
        } else {
            assert!(matches!(
                result,
                Err(AdmissionError::InvalidModule(
                    "reserved Native declaration and runtime ABI disagree"
                ))
            ));
        }
    }
}

fn host_provider(identity: &ModuleIdentity) -> (ExecutableModule, DefinitionContext, DefinitionId) {
    let context = DefinitionContext::new().unwrap();
    let owner = context.intern_root(identity).unwrap();
    let player = context
        .intern_child(owner, DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let provider = ExecutableModule {
        identity: identity.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_paths: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: player,
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                    path_access: PathAccess::ReadOnly,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
    };
    (provider, context, player)
}

#[test]
fn source_host_needs_its_own_schema_and_cannot_be_constructed() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let mut database = AnalysisDatabase::default();
    let marker = "pub native host type Player;";
    let file = sources
        .set("marker.kgr", marker.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let player = &checked.root().lowered.module.native_types[0];
    assert!(player.is_host);
    let Err(AdmissionError::MissingHostSchema(path)) =
        CheckedCompilation::from_program(&checked, &cancel)
    else {
        panic!("a source marker must not supply a schema")
    };
    assert_eq!(
        path.module(),
        checked.root().lowered.source.module_identity()
    );
    assert_eq!(path.name(), Some("Player"));

    let identity = checked.root().lowered.source.module_identity();
    let (provider, context, provider_player) = host_provider(identity);
    let provider = DefinitionMetadata::checked(context.snapshot(), provider, &cancel).unwrap();
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(identity, &provider)],
        &cancel,
    )
    .unwrap();
    let module = admitted.module(admitted.root()).unwrap();
    let [schema] = module.registered_host_schemas() else {
        panic!("exactly one projected Host schema")
    };
    assert_ne!(schema.declaration, provider_player);
    assert_eq!(
        schema.declaration,
        checked.root().definitions().lookup(&path).unwrap()
    );
    assert_eq!(
        schema.definition,
        provider.records().host_schemas[0].definition
    );
    assert!(module.registered_host_paths().is_empty());
    assert_eq!(admitted.exports().namespaces()[identity].types.len(), 1);
    assert!(
        admitted.exports().namespaces()[identity]
            .types
            .contains_key("Player")
    );

    let outside = identity.child("outside").unwrap();
    for (evidence, error) in [
        (
            vec![(&outside, &provider)],
            "provider owner outside checked closure",
        ),
        (
            vec![(identity, &provider), (identity, &provider)],
            "duplicate provider owner",
        ),
    ] {
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, &cancel)
                .err(),
            Some(AdmissionError::InvalidModule(error)),
        );
    }

    let mut originless = checked
        .root()
        .to_unverified(&cancel)
        .unwrap()
        .into_records();
    Arc::make_mut(&mut originless.lowered).module.native_types[0].name_span = None;
    let originless =
        CheckedAnalysis::adopt_scoped(&originless, checked.root().definitions(), &cancel).unwrap();
    assert!(matches!(
        CheckedModule::admit(
            &originless,
            Some(&provider),
            &cancel,
            &mut SourceBudget::new(&cancel),
        ),
        Err(AdmissionError::InvalidModule(
            "Host declaration has no matching source origin"
        )),
    ));

    sources
        .set(
            "marker.kgr",
            format!("{marker}\nfn mint() -> Player {{ Player {{}} }}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let Err(ProgramCheckError::Diagnostics(errors)) = snapshot.check_program(file, &cancel) else {
        panic!("a Host type must not have a script constructor")
    };
    assert!(
        errors.iter().any(|error| matches!(
            &error.diagnostic.kind,
            DiagnosticKind::InvalidStructInitializer { struct_name, .. } if struct_name == "Player"
        )),
        "{errors:?}"
    );
}

#[test]
fn source_host_evidence_rejects_wrong_owner_and_mismatched_contracts() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "marker.kgr",
            "pub native host type Player;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let identity = checked.root().lowered.source.module_identity();
    let (provider, context, player) = host_provider(identity);
    let other_identity = identity.child("other").unwrap();
    let (wrong_owner, other_context, _) = host_provider(&other_identity);
    let mut generic = provider.clone();
    generic.host_schemas[0]
        .definition
        .generic_params
        .push(GenericParam {
            owner: player,
            position: 0,
        });
    let mut with_field = provider.clone();
    with_field.host_schemas[0].definition.fields.push(FieldDef {
        name: "hp".into(),
        ty: Ty::Builtin(BuiltinType::I32),
        mutable: false,
        visibility: Visibility::Public,
        host_policy: Some(HostFieldPolicy {
            readable: true,
            path_access: PathAccess::ReadOnly,
        }),
    });
    let mut with_path = provider.clone();
    with_path.host_paths.push(HostPathDeclaration {
        root: player,
        segments: vec![HostPathSegmentDeclaration::Index(
            HostIndexSegmentDeclaration {
                slot: 0,
                collection: Ty::Host(player),
                index: Ty::Builtin(BuiltinType::I32),
                result: Ty::Builtin(BuiltinType::I32),
                access: PathAccess::ReadOnly,
            },
        )],
        access: PathAccess::ReadWrite,
        schema_epoch: 1,
    });
    let mut readable_path = with_path.clone();
    readable_path.host_paths[0].access = PathAccess::ReadOnly;
    let readable_path =
        DefinitionMetadata::checked(context.snapshot(), readable_path, &cancel).unwrap();
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(identity, &readable_path)],
        &cancel,
    )
    .unwrap();
    let module = admitted.module(admitted.root()).unwrap();
    let [path] = module.registered_host_paths() else {
        panic!("one admitted dynamic Host path");
    };
    let [HostPathSegmentDeclaration::Index(index)] = path.segments.as_slice() else {
        panic!("the projected path retains its index step");
    };
    assert_eq!(path.root, module.registered_host_schemas()[0].declaration);
    assert_eq!(index.collection, Ty::Host(path.root));
    assert_eq!(index.index, Ty::Builtin(BuiltinType::I32));
    assert_eq!(path.schema_epoch, 1);

    let mut duplicate = provider.clone();
    duplicate
        .host_schemas
        .push(provider.host_schemas[0].clone());
    for (records, scope, reason) in [
        (
            wrong_owner,
            &other_context,
            "provider module identity mismatch",
        ),
        (
            generic,
            &context,
            "Host declaration and provider schema disagree",
        ),
        (
            with_field,
            &context,
            "Host declaration and provider schema disagree",
        ),
        (
            with_path,
            &context,
            "provider path disagrees with checked Host schemas or access",
        ),
        (duplicate, &context, "duplicate provider Host schema"),
    ] {
        let provider = DefinitionMetadata::checked(scope.snapshot(), records, &cancel).unwrap();
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(
                &checked,
                &[(identity, &provider)],
                &cancel
            )
            .err(),
            Some(AdmissionError::InvalidModule(reason)),
        );
    }

    sources
        .set(
            "marker.kgr",
            "pub native host type Player { pub val hp: i32 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let provider = DefinitionMetadata::checked(context.snapshot(), provider, &cancel).unwrap();
    assert_eq!(
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(identity, &provider)],
            &cancel
        )
        .err(),
        Some(AdmissionError::InvalidModule(
            "Host declaration and provider schema disagree"
        )),
    );

    sources
        .set(
            "marker.kgr",
            "pub struct Player {}".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    assert!(matches!(
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(identity, &provider)],
            &cancel
        ),
        Err(AdmissionError::InvalidModule(
            "provider schema has no checked Host declaration"
        )),
    ));
}

#[test]
fn admitted_bodies_keep_owner_arena_and_completion_evidence_together() {
    let text = include_str!("../../../tests/fixtures/analysis/checked_parameters.kgr");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("input.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let snapshot = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let program = snapshot.check_program(file, &Default::default()).unwrap();
    let compilation = CheckedCompilation::from_program(&program, &Default::default()).unwrap();
    let module = compilation.module(compilation.root()).unwrap();
    let headers = module.headers();
    let initializer = module
        .static_initializer_span(headers.statics[0].id)
        .unwrap();
    assert_eq!(
        &module.source().text()[initializer.start..initializer.end],
        "N"
    );
    let evidence = module.provenance();
    assert_eq!(evidence.initializers.len(), 1);
    let initializer = evidence
        .bodies
        .iter()
        .find(|body| body.initializer.is_some())
        .unwrap();
    assert_eq!(initializer.tokens.len(), 1);
    assert_eq!(initializer.tokens[0].text, "N");
    assert!(
        evidence
            .bodies
            .iter()
            .filter(|body| body.initializer.is_none())
            .all(|body| body.tokens.is_empty() && body.facts.is_empty())
    );

    let constant = module
        .environment()
        .local_constant(headers.constants[0].id)
        .unwrap();
    assert_eq!(constant.ty, &TypeId::Builtin(BuiltinType::I32));
    let header = &headers.implementations[0];
    assert!(header.methods.is_empty());
    let implementation = module.implementation(header.id).unwrap();
    assert!(implementation.interface.is_none());
    assert_eq!(implementation.generic_params.len(), 1);
    let parameter = TypeId::Generic(implementation.generic_params[0].clone());
    assert_eq!(implementation.bounds[&parameter].len(), 1);
    let TypeId::Struct(receiver) = implementation.receiver else {
        panic!("inherent receiver");
    };
    assert_eq!(receiver.arguments, [parameter]);
    let alias = &headers.aliases[0];
    let declaration = module
        .environment()
        .definition(ResolvedName::TypeAlias(alias.id))
        .unwrap();
    let template = module
        .environment()
        .declarations()
        .imported_types()
        .alias(&declaration)
        .unwrap();
    assert!(matches!(template.target, TypeId::Struct(_)));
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
    let value = first.block(root).unwrap().tail_expr.unwrap();
    assert_eq!(
        first.expression_facts(value).unwrap().ty,
        Some(TypeId::Builtin(BuiltinType::I32))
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
        Some(&TypeId::Builtin(BuiltinType::I32))
    );
    assert_eq!(
        second.parameter_type(other_parameter),
        Some(&TypeId::Builtin(BuiltinType::Bool))
    );
    let binding = first.binding(BindingId::Parameter(parameter)).unwrap();
    assert_eq!(binding.span.start, text.find("value: i32").unwrap());
    assert_eq!(&text[binding.span.start..binding.span.end], "value");
    for invalid in [
        other_parameter,
        ParamId::new(parameter.arena(), parameter.owner(), 1),
        ParamId::new(parameter.arena(), HirOwner::Declaration, 0),
    ] {
        assert!(first.parameter_type(invalid).is_none());
        assert!(first.binding(BindingId::Parameter(invalid)).is_none());
    }
    assert!(second.parameter_type(parameter).is_none());
    let BodyRoot::Block(second_root) = second.root() else {
        panic!("function block")
    };
    let matching = second.block(second_root).unwrap().tail_expr.unwrap();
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
    let newer_compilation =
        CheckedCompilation::from_program(&newer_program, &Default::default()).unwrap();
    let newer_module = newer_compilation.module(newer_compilation.root()).unwrap();
    assert_eq!(
        first
            .environment()
            .signatures()
            .function(first_function.id)
            .unwrap()
            .return_type,
        TypeId::Builtin(BuiltinType::I32),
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
        TypeId::Builtin(BuiltinType::I64),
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
        Some(&TypeId::Builtin(BuiltinType::I64))
    );
    assert_eq!(
        first.parameter_type(parameter),
        Some(&TypeId::Builtin(BuiltinType::I32))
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
        Some(TypeId::Builtin(BuiltinType::I32))
    );

    // A separate analysis of the same lowering must not accept a key to these facts.
    let cancel = CancellationToken::default();
    let root = program.root();
    let mut rechecked = root.to_unverified(&cancel).unwrap().into_records();
    rechecked.declarations =
        rechecked
            .declarations
            .with_bindings(&rechecked.lowered, &rechecked.names, &cancel);
    let rechecked = CheckedAnalysis::adopt_scoped(&rechecked, root.definitions(), &cancel).unwrap();
    let rechecked =
        CheckedModule::admit(&rechecked, None, &cancel, &mut SourceBudget::new(&cancel)).unwrap();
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

    // Simulate an internal producer dropping completion evidence after checking.
    // Admission must reject even though the former checked envelope had no diagnostics.
    let mut incomplete = program
        .root()
        .to_unverified(&Default::default())
        .unwrap()
        .into_records();
    incomplete.typed.valid_bodies.remove(&first_function.id);
    let incomplete = CheckedAnalysis::adopt_scoped(
        &incomplete,
        program.root().definitions(),
        &Default::default(),
    )
    .unwrap();
    assert!(matches!(
        CheckedModule::admit(
            &incomplete,
            None,
            &Default::default(),
            &mut SourceBudget::new(&Default::default())
        ),
        Err(AdmissionError::InvalidBody { .. })
    ));
    let native = compilation
        .modules()
        .iter()
        .find_map(|module| {
            module
                .headers()
                .functions
                .iter()
                .find(|function| function.implementation.script_body().is_some())
                .map(|function| (module, function.id))
        })
        .expect("foundation supplies ordinary Script default bodies");
    let source = program
        .modules()
        .iter()
        .find(|module| {
            module.lowered.source.module_identity() == native.0.source().module_identity()
        })
        .unwrap();
    let mut inconsistent = source
        .to_unverified(&Default::default())
        .unwrap()
        .into_records();
    Arc::make_mut(&mut inconsistent.lowered).module.functions[native.1.index()].implementation =
        HirImplementation::Required;
    let inconsistent =
        CheckedAnalysis::adopt_scoped(&inconsistent, source.definitions(), &Default::default())
            .unwrap();
    assert!(matches!(
        CheckedModule::admit(
            &inconsistent,
            None,
            &Default::default(),
            &mut SourceBudget::new(&Default::default())
        ),
        Err(AdmissionError::InvalidModule(
            "function implementation and checked contract disagree"
        ))
    ));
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
        CheckedCompilation::from_program(&program, &cancelled),
        Err(AdmissionError::Cancelled)
    ));
}
