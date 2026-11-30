use crate::{
    bytecode::lower_program_to_bytecode,
    source::program::lower_program_to_mir,
    tests::{common, provider},
};
use kagari_bytecode::instruction::{BytecodeInstruction, CallTarget};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, PackageId};
use kagari_hir::{analysis::AnalysisDatabase, compile_input::native::checked_native_signature};
use kagari_mir::codec::{decode_program, encode_program};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding,
    installation::{NativeInstallation, source::HostRegistrations},
};
use kagari_source::source_database::SourceDatabase;
use kagari_types::{
    declaration::{
        NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{
            HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration,
            HostVirtualSegmentDeclaration, NativePathOperation,
            NativePathOperationKind::{Add, Read, Set},
        },
    },
    scalar::BuiltinType,
    ty::Ty,
};

#[test]
fn native_path_calls_require_only_the_selected_path_and_its_schema_closure() {
    let cancel = Default::default();
    let owner = ModuleIdentity {
        package: PackageId("example".into()),
        path: vec!["roots".into()],
    };
    let caller = ModuleIdentity {
        package: PackageId("caller".into()),
        path: vec![],
    };
    let mut sources = SourceDatabase::default();
    let root = provider::document(
        &mut sources,
        "native-path-operation.kgr",
        &caller,
        include_str!("../../../../tests/fixtures/native-path-operation.kgr"),
    );
    let api = provider::document(
        &mut sources,
        "native-path-provider.kgr",
        &owner,
        include_str!("../../../../tests/fixtures/native-path-provider.kgr"),
    );
    let source = provider::with_dependency(sources.snapshot(), &caller, "example", &owner);
    let mut database = AnalysisDatabase::default();
    let signatures = database.signatures(source.clone(), &cancel).unwrap();
    let file = signatures.file(api).unwrap();
    let defs = file.definitions();
    let declaration = defs.lookup_root(&owner).unwrap();
    let child = |parent, kind, name| defs.lookup_child(parent, kind, name, 0).unwrap();
    let [player, stats, spare] =
        ["Player", "Stats", "Spare"].map(|name| child(declaration, DefinitionKind::HostType, name));
    let read = child(declaration, DefinitionKind::Function, "score");
    let set = child(declaration, DefinitionKind::Function, "reset");
    let add = child(
        child(declaration, DefinitionKind::Impl, ""),
        DefinitionKind::Method,
        "score",
    );
    let indexed = |name: &str, collection| HostPathDeclaration {
        root: player,
        segments: vec![
            HostPathSegmentDeclaration::Virtual(HostVirtualSegmentDeclaration {
                name: name.into(),
                result: Ty::Host(collection),
                access: PathAccess::ReadWrite,
            }),
            HostPathSegmentDeclaration::Index(HostIndexSegmentDeclaration {
                slot: 0,
                collection: Ty::Host(collection),
                index: Ty::Builtin(BuiltinType::U64),
                result: Ty::Builtin(BuiltinType::I32),
                access: PathAccess::ReadWrite,
            }),
        ],
        access: PathAccess::ReadWrite,
        schema_epoch: 7,
    };
    let path = indexed("stats", stats);
    let other = indexed("other", spare);
    let expected =
        [(read, Read, &path), (add, Add, &path), (set, Set, &other)].map(|(id, kind, path)| {
            (
                id,
                NativePathOperation {
                    kind,
                    path: path.clone(),
                },
            )
        });
    let bindings = expected.iter().map(|(id, operation)| {
        let mut function = checked_native_signature(file, *id, &cancel)
            .unwrap()
            .into_records();
        function.host_policy = Some(HostCallPolicy {
            passing: vec![HostPassingStyle::Owned; function.params.len()],
            effects: HostFunctionEffects {
                may_mutate_host_state: operation.kind != Read,
                may_trap: true,
                ..Default::default()
            },
        });
        (
            provider::scoped(
                defs,
                NativeDeclaration {
                    declaration: *id,
                    function,
                    callable_requirements: vec![],
                    concrete_result: None,
                    path_operation: Some(operation.clone()),
                },
            ),
            PendingBinding::path_operation(),
        )
    });
    let schemas =
        [("Stats", stats), ("Spare", spare), ("Player", player)].map(|(name, declaration)| {
            provider::scoped(
                defs,
                TypeDeclaration {
                    declaration,
                    definition: TypeDef {
                        name: name.into(),
                        kind: TypeDefKind::Host(HostTypePolicy {
                            ownership: HostTypeOwnership::HostRoot,
                            reflection: HostReflectionPolicy::Metadata,
                            path_access: PathAccess::ReadWrite,
                        }),
                        fields: vec![],
                        variants: vec![],
                        generic_params: vec![],
                        bounds: vec![],
                    },
                },
            )
        });
    let installation = NativeInstallation::prepare_checked_source(
        &[],
        provider::catalog(&signatures, [api]),
        bindings,
        HostRegistrations {
            types: schemas.into(),
            paths: [&other, &path]
                .map(|path| {
                    (
                        provider::scoped(defs, path.clone()),
                        provider::i32_path(true),
                    )
                })
                .into(),
        },
        &cancel,
    )
    .unwrap();
    let checked = database
        .snapshot(source, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let input = common::compilation_with(&checked, installation.executable_modules());
    let context = input.definition_context();
    let mir = lower_program_to_mir(&input, &Default::default()).unwrap();
    // Bytecode selection must need no HIR or registration lookup after MIR was exported.
    let bytes = encode_program(&mir, &Default::default()).unwrap();
    let restored = decode_program(&bytes, &Default::default()).unwrap();
    let bytecode = lower_program_to_bytecode(&restored, &Default::default()).unwrap();
    let program = common::adopt_bytecode(&context, bytecode.into_unverified());
    let provider = program
        .modules
        .iter()
        .find(|module| module.identity == owner)
        .unwrap();
    for (id, operation) in expected {
        let decl = provider
            .native_declarations
            .iter()
            .find(|d| d.declaration == id)
            .unwrap();
        assert_eq!(decl.path_operation.as_ref(), Some(&operation));
    }
    let caller = &program.modules[program.root.index()];
    assert_eq!(caller.path_declarations, [path]);
    assert_eq!(
        caller
            .external_types
            .iter()
            .map(|ty| ty.declaration)
            .collect::<Vec<_>>(),
        [player, stats]
    );
    assert!(
        caller.paths.is_empty(),
        "ordinary calls do not use path opcodes"
    );
    let relay = caller.functions.iter().find(|f| f.name == "relay").unwrap();
    let calls: Vec<_> = relay
        .instructions
        .iter()
        .filter_map(|instruction| match instruction {
            BytecodeInstruction::Call {
                callee: CallTarget::Native(index),
                dst: Some(dst),
                args,
            } => Some((&caller.native_imports[index.index()], *dst, args.as_slice())),
            _ => None,
        })
        .collect();
    let [
        (read_call, read_result, [read_root, read_key]),
        (add_call, _, [add_root, add_key, rhs]),
    ] = calls.as_slice()
    else {
        panic!("expected the nested read and add calls: {calls:?}");
    };
    assert_eq!(
        [
            read_call.instance.declaration,
            add_call.instance.declaration
        ],
        [read, add]
    );
    for slot in [read_root, add_root] {
        assert_eq!(
            relay.metadata.semantic.slots.get(&slot.index()),
            Some(&Ty::Host(player))
        );
    }
    for slot in [read_key, add_key] {
        assert_eq!(
            relay.metadata.semantic.slots.get(&slot.index()),
            Some(&Ty::Builtin(BuiltinType::U64))
        );
    }
    assert_eq!(read_result, rhs);
    assert_eq!(
        add_call.signature.params,
        [
            Ty::Host(player),
            Ty::Builtin(BuiltinType::U64),
            Ty::Builtin(BuiltinType::I32)
        ]
    );
}
