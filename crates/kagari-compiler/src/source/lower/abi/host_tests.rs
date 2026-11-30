use super::collect_module_abi;
use crate::tests::{common::compilation_with, provider, standard::capture};
use crate::{
    bytecode::lower_program_to_bytecode,
    source::{
        elaborate::{
            elaborate,
            model::{CheckedExprKind, CheckedPlaceKind},
        },
        lower::MirLoweringError,
        program::{SourceProgramError, lower_program_to_mir},
    },
};
use kagari_bytecode::{
    artifact::{ArtifactBuildOptions, ArtifactCompatibility, KbcArtifact},
    program::verified::VerifiedBytecodeProgram,
};
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext, table::DefinitionId,
};
use kagari_contract::types::{PublicItem, verify};
use kagari_hir::{
    analysis::AnalysisDatabase,
    compile_input::program::{AdmissionError, CheckedCompilation},
    types::TypeId,
};
use kagari_mir::{
    codec::{decode_program, encode_program},
    function::MirFunction,
    instruction::{CallTarget, Instruction, Terminator},
    program::verify_program as verify_mir_program,
};
use kagari_runtime::native::installation::{NativeInstallation, source::HostRegistrations};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    declaration::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostFieldPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{HostPathDeclaration, HostPathSegmentDeclaration},
    },
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};

#[test]
fn sealed_host_type_does_not_authorize_a_new_native_entry() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "bounce.kgr",
            include_str!("../../../../tests/fixtures/host-evidence-only.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let source = sources.snapshot();
    let signatures = database.signatures(source.clone(), &cancel).unwrap();
    let game = signatures
        .declaration_snapshot()
        .files()
        .find(|file| file.source().module_identity().path == ["game"])
        .unwrap()
        .source();
    let catalog = provider::catalog(&signatures, [game.id()]);
    let definitions = signatures.file(game.id()).unwrap().definitions();
    let owner = definitions.lookup_module(game.module_identity()).unwrap();
    let player = definitions
        .lookup_child(owner.definition(), DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let schema = provider::scoped(
        definitions,
        TypeDeclaration {
            declaration: player,
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::Opaque,
                    reflection: HostReflectionPolicy::Hidden,
                    path_access: PathAccess::None,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        },
    );
    let installation = NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        [],
        HostRegistrations {
            types: vec![schema],
            paths: vec![],
        },
        &cancel,
    )
    .unwrap();
    let snapshot = database.snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let owner = checked
        .root()
        .definitions()
        .lookup_module(game.module_identity())
        .unwrap();
    let Err(AdmissionError::MissingNativeEvidence(entry)) =
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(owner, &installation.executable_modules()[0])],
            &cancel,
        )
    else {
        panic!("a Host schema cannot authorize an authored Native callable")
    };
    assert_eq!(entry.path.last().unwrap().name, "bounce");
}

// This fixture has one `if stop` and no loops. Walk the chosen branch rather
// than treating basic-block storage order as execution order.
fn relay_instructions(function: &MirFunction, stop: bool) -> Vec<&Instruction> {
    let mut instructions = Vec::new();
    let mut next = function.entry;
    for _ in &function.blocks {
        let block = &function.blocks[next.index()];
        instructions.extend(&block.instructions);
        next = match block.terminator.as_ref().unwrap() {
            Terminator::Jump(target) => *target,
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => {
                if stop {
                    *then_block
                } else {
                    *else_block
                }
            }
            Terminator::Return(_) => return instructions,
            other => panic!("unexpected relay terminator: {other:?}"),
        };
    }
    panic!("relay did not return")
}

#[test]
fn external_native_abi_preserves_shared_field_policy_and_nominal_scope() {
    let cancel = Default::default();
    let caller_owner = ModuleIdentity {
        package: PackageId("relay".into()),
        path: vec![],
    };
    let provider_owner = ModuleIdentity {
        package: PackageId("example".into()),
        path: vec!["roots".into()],
    };
    let mut sources = SourceDatabase::default();
    let root = provider::document(
        &mut sources,
        "external-abi.kgr",
        &caller_owner,
        include_str!("../../../../tests/fixtures/registered-field-path.kgr"),
    );
    let api = provider::document(
        &mut sources,
        "field-path-provider.kgr",
        &provider_owner,
        include_str!("../../../../tests/fixtures/field-path-provider.kgr"),
    );
    let source = capture(provider::with_dependency(
        sources.snapshot(),
        &caller_owner,
        "example",
        &provider_owner,
    ));
    let mut database = AnalysisDatabase::default();
    let signatures = database.signatures(source.clone(), &cancel).unwrap();
    let source_defs = signatures.file(api).unwrap().definitions();
    let player = source_defs
        .lookup_child(
            source_defs.lookup_root(&provider_owner).unwrap(),
            DefinitionKind::HostType,
            "Player",
            0,
        )
        .unwrap();
    let field = |name| {
        source_defs
            .lookup_child(player, DefinitionKind::Field, name, 0)
            .unwrap()
    };
    let schema = TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: PathAccess::ReadWrite,
        }),
        generic_params: vec![],
        bounds: vec![],
        variants: vec![],
        fields: [
            (
                "hp",
                Ty::Builtin(BuiltinType::I32),
                Visibility::Public,
                true,
                PathAccess::ReadWrite,
            ),
            (
                "parent",
                Ty::Host(player),
                Visibility::Private,
                false,
                PathAccess::ReadOnly,
            ),
            (
                "baseline",
                Ty::Host(player),
                Visibility::Public,
                false,
                PathAccess::ReadOnly,
            ),
        ]
        .into_iter()
        .map(|(name, ty, visibility, mutable, path_access)| FieldDef {
            name: name.into(),
            ty,
            visibility,
            mutable,
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access,
            }),
        })
        .collect(),
    };
    // Only the complete path has an adapter: reading an intermediate view is not equivalent.
    let path = HostPathDeclaration {
        root: player,
        segments: [field("baseline"), field("hp")]
            .map(HostPathSegmentDeclaration::Field)
            .into(),
        access: PathAccess::ReadWrite,
        schema_epoch: 17,
    };
    let install = |path: HostPathDeclaration| {
        NativeInstallation::prepare_checked_source(
            &[],
            provider::catalog(&signatures, [api]),
            [],
            HostRegistrations {
                types: vec![provider::scoped(
                    source_defs,
                    TypeDeclaration {
                        declaration: player,
                        definition: schema.clone(),
                    },
                )],
                paths: vec![(
                    provider::scoped(source_defs, path),
                    provider::i32_path(false),
                )],
            },
            &cancel,
        )
        .unwrap()
    };
    let installation = install(path.clone());
    let snapshot = database.snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = compilation_with(&checked, installation.executable_modules());
    let provider = input
        .modules()
        .iter()
        .find(|module| module.source().module_identity() == &provider_owner)
        .unwrap();
    let context = DefinitionContext::new().unwrap();
    let definitions = provider.environment().definitions();
    let abi = collect_module_abi(provider).unwrap();
    let [PublicItem::Type(ty)] = abi.public_items.as_slice() else {
        panic!("external type ABI")
    };
    assert_eq!(ty.kind, schema.kind);
    assert_eq!(ty.fields[0], schema.fields[0]);
    assert_eq!(ty.fields[1].host_policy, schema.fields[1].host_policy);
    assert_eq!(ty.fields[1].visibility, Visibility::Private);
    let Ty::Host(parent) = ty.fields[1].ty else {
        panic!("nominal external member")
    };
    assert_eq!(
        definitions.resolve(parent).unwrap().to_path(),
        source_defs.resolve(player).unwrap().to_path()
    );
    verify::validate(
        &abi.public_items,
        &provider_owner,
        &Default::default(),
        definitions,
    )
    .unwrap();
    // This exercises the previously failing recursive external dependency through
    // both portable products and rejects schema copies that disagree with providers.
    let mir = lower_program_to_mir(&input, &Default::default()).unwrap();
    let expected = &provider::scoped(source_defs, path.clone())
        .import_into(&input.definition_context(), &cancel)
        .unwrap()
        .into_records();
    let expanded = |owner: DefinitionId, fields: &[(DefinitionId, TypeId)]| {
        assert_eq!(owner, expected.root);
        assert_eq!(
            fields
                .iter()
                .map(|(field, _)| HostPathSegmentDeclaration::Field(*field))
                .collect::<Vec<_>>(),
            expected.segments
        );
        assert_eq!(fields[0].1, TypeId::Host(owner));
        assert_eq!(fields[1].1, TypeId::Builtin(BuiltinType::I32));
    };
    let mut expanded_paths = 0;
    for module in input.modules() {
        for input in module.bodies() {
            let body = elaborate(input, &Default::default()).unwrap();

            for value in &body.operations {
                if let CheckedExprKind::HostRead(path) = &value.kind {
                    assert_eq!(
                        &module.source().text()[value.span.start..value.span.end],
                        "players[index()].baseline.hp"
                    );
                    expanded(path.owner, &path.fields);
                    expanded_paths += 1;
                }
            }
            for (id, place) in &body.places {
                if let CheckedPlaceKind::Host(path) = &place.kind {
                    let span = input.place_span(*id).unwrap();
                    assert_eq!(
                        &module.source().text()[span.start..span.end],
                        "players[index()].baseline.hp"
                    );
                    expanded(path.owner, &path.fields);
                    expanded_paths += 1;
                }
            }
        }
    }
    assert_eq!(expanded_paths, 2);
    let caller = mir
        .modules()
        .iter()
        .find(|m| &m.identity == mir.root())
        .unwrap();
    let relay = caller.functions.iter().find(|f| f.name == "relay").unwrap();
    let fingerprint = expected
        .contract(&caller.external_types, mir.definitions())
        .unwrap()
        .fingerprint(mir.definitions())
        .unwrap();
    let steps = |stop| {
        let mut steps = Vec::new();
        let mut captured_array = None;
        let mut destination = None;
        for instruction in relay_instructions(relay, stop) {
            if let Some(path) = instruction.path_reference() {
                assert_eq!(path.declaration.as_ref(), Some(expected));
                assert_eq!(path.contract_fingerprint, fingerprint);
            }
            match instruction {
                Instruction::LoadLocal { dst, local }
                    if *local == relay.params[0].local && captured_array.is_none() =>
                {
                    captured_array = Some(*dst);
                    steps.push("capture players");
                }
                Instruction::Call {
                    callee: CallTarget::Function(id),
                    ..
                } => steps.push(caller.functions[id.index()].name.as_str()),
                Instruction::ReadAggregateIndex { dst, base, .. } => {
                    assert_eq!(Some(*base), captured_array);
                    destination = Some(*dst);
                    steps.push("index read");
                }
                Instruction::Call {
                    callee: CallTarget::Native(import),
                    ..
                } => {
                    assert_eq!(
                        mir.definitions()
                            .resolve(import.instance.declaration)
                            .unwrap()
                            .last()
                            .unwrap()
                            .name,
                        "index"
                    );
                    steps.push("index read");
                }
                Instruction::ModifyPath { root_or_view, .. } => {
                    assert_eq!(Some(*root_or_view), destination);
                    steps.push("modify");
                }
                Instruction::ReadPath { .. } => steps.push("read"),
                _ => (),
            }
        }
        steps
    };
    assert_eq!(steps(true), ["capture players", "index"]);
    assert_eq!(
        steps(false),
        [
            "capture players",
            "index",
            "delta",
            "index read",
            "modify",
            "index",
            "index read",
            "read"
        ]
    );

    let wire = encode_program(&mir, &Default::default()).unwrap();
    let restored = decode_program(&wire, &Default::default()).unwrap();
    assert_eq!(
        wire,
        encode_program(&restored, &Default::default()).unwrap()
    );
    let bytecode = lower_program_to_bytecode(&restored, &Default::default())
        .map(|program| program.into_unverified())
        .unwrap();
    let bytecode = bytecode
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    VerifiedBytecodeProgram::new(bytecode.clone(), &context, &Default::default()).unwrap();
    let artifact = KbcArtifact::from_program(
        bytecode.clone(),
        ArtifactBuildOptions::default(),
        &context,
        &Default::default(),
    )
    .unwrap();
    let bytes = artifact.to_bytes(&context.snapshot()).unwrap();
    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    assert_eq!(
        bytes,
        decoded.records().to_bytes(decoded.definitions()).unwrap()
    );
    let decoded = decoded
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    decoded
        .validate_for_loader(
            &ArtifactCompatibility::default(),
            &context,
            &Default::default(),
        )
        .unwrap();

    let mut forged_mir = restored
        .into_unverified()
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    let caller = forged_mir
        .modules
        .iter_mut()
        .find(|module| module.identity == checked.root().lowered.source.module_identity().clone())
        .unwrap();
    assert_eq!(caller.external_types.len(), 1);
    caller.external_types[0].definition.fields[0].mutable = false;
    caller.external_types[0].definition.fields[0]
        .host_policy
        .as_mut()
        .unwrap()
        .path_access = PathAccess::ReadOnly;
    assert!(verify_mir_program(forged_mir, &context, &Default::default()).is_err());

    let mut forged_bytecode = bytecode;
    let caller_index = forged_bytecode.root.index();
    forged_bytecode.modules[caller_index].external_types[0]
        .definition
        .fields[0]
        .mutable = false;
    forged_bytecode.modules[caller_index].external_types[0]
        .definition
        .fields[0]
        .host_policy
        .as_mut()
        .unwrap()
        .path_access = PathAccess::ReadOnly;
    assert!(VerifiedBytecodeProgram::new(forged_bytecode, &context, &Default::default()).is_err());

    // A valid adapter for the same leaf on a different chain cannot implement this operation.
    let mut wrong_chain = path;
    wrong_chain.segments.remove(0);
    let wrong_installation = install(wrong_chain);
    let admitted = compilation_with(&checked, wrong_installation.executable_modules());
    assert!(matches!(
        lower_program_to_mir(&admitted, &Default::default()),
        Err(SourceProgramError::Lowering {
            error: MirLoweringError::MissingBinding("no registered path for checked Host fields"),
            ..
        })
    ));
}
