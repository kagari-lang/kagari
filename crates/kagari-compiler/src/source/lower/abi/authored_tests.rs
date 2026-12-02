use crate::{
    bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir, tests::common,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, map::DefinitionContext, metadata::DefinitionMetadata},
};
use kagari_hir::{
    analysis::AnalysisDatabase,
    compile_input::{
        native::checked_native_signature,
        program::{AdmissionError, CheckedCompilation},
    },
};
use kagari_mir::codec::{decode_program, encode_program};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        FieldDef, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFieldPolicy, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{
            HostPathDeclaration, HostPathSegmentDeclaration, NativePathOperation,
            NativePathOperationKind,
        },
        requirement::NativeCallableRequirement,
    },
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

#[test]
fn authored_executable_provider_materializes_ordered_operations_and_paths() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "caller.kgr",
            include_str!("../../../../tests/fixtures/authored-executable-provider.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let signatures = database.signatures(sources.snapshot(), &cancel).unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let api = checked
        .modules()
        .iter()
        .find(|module| module.lowered.source.module_identity().path_eq(&["api"]))
        .unwrap();
    let file = signatures.file(api.lowered.source.id()).unwrap();
    let identity = file.source().module_identity();
    let definitions = file.definitions();
    let owner = definitions.lookup_module(identity).unwrap();
    let child = |parent, kind, name, occurrence| {
        definitions
            .lookup_child(parent, kind, name, occurrence)
            .unwrap()
    };
    let root = owner.definition();
    let read = child(root, DefinitionKind::Trait, "Read", 0);
    let override_type = Ty::Struct(NominalTy {
        declaration: child(root, DefinitionKind::Struct, "Override", 0),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let baseline = child(read, DefinitionKind::Method, "baseline", 0);
    let default = child(read, DefinitionKind::Method, "sample", 0);
    let implementation = child(root, DefinitionKind::Impl, "", 0);
    let overridden = child(implementation, DefinitionKind::Method, "sample", 0);
    let inherent = child(
        child(root, DefinitionKind::Impl, "", 1),
        DefinitionKind::Method,
        "raw",
        0,
    );
    let produce = child(root, DefinitionKind::Function, "produce", 0);
    let read_hp = child(root, DefinitionKind::Function, "read_hp", 0);
    let player = child(root, DefinitionKind::HostType, "Player", 0);
    let field = child(player, DefinitionKind::Field, "hp", 0);
    let i32_ty = Ty::Builtin(BuiltinType::I32);
    let bool_ty = Ty::Builtin(BuiltinType::Bool);
    let path = HostPathDeclaration {
        root: player,
        segments: vec![HostPathSegmentDeclaration::Field(field)],
        access: PathAccess::ReadOnly,
        schema_epoch: 27,
    };
    let requirement = |receiver, member| NativeCallableRequirement {
        receiver,
        interface: NominalTy {
            declaration: read,
            arguments: vec![],
            associated_types: Default::default(),
        },
        member,
        arguments: vec![],
    };
    assert!(matches!(
        checked_native_signature(file, baseline, &cancel),
        Err(AdmissionError::InvalidModule(_))
    ));
    let native_declarations = [default, overridden, inherent, produce, read_hp]
        .into_iter()
        .map(|id| {
            let function = checked_native_signature(file, id, &cancel)
                .unwrap()
                .into_records();
            let mut native = NativeDeclaration {
                declaration: id,
                function,
                callable_requirements: vec![],
                concrete_result: None,
                path_operation: None,
            };
            if id == default {
                native
                    .callable_requirements
                    .push(requirement(override_type.clone(), baseline));
            } else if id == produce {
                let parameter = native.function.generic_params[0].as_type();
                native.concrete_result = Some(parameter.clone());
                native.callable_requirements = [default, baseline, default]
                    .map(|member| requirement(parameter.clone(), member))
                    .into();
            } else if id == read_hp {
                native.function.host_policy = Some(HostCallPolicy {
                    passing: vec![HostPassingStyle::Owned],
                    effects: Default::default(),
                });
                native.path_operation = Some(NativePathOperation {
                    path: path.clone(),
                    kind: NativePathOperationKind::Read,
                });
            }

            native
        })
        .collect();
    let records = ExecutableModule {
        identity: identity.clone(),
        native_declarations,
        native_storage: vec![],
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
                fields: vec![FieldDef {
                    host_policy: Some(HostFieldPolicy {
                        readable: true,
                        path_access: PathAccess::ReadOnly,
                    }),
                    visibility: Visibility::Public,
                    name: "hp".into(),
                    ty: i32_ty,
                    mutable: false,
                }],
                variants: vec![],
            },
        }],
        host_paths: vec![path.clone()],
    };
    let scoped =
        |records| DefinitionMetadata::checked(definitions.clone(), records, &cancel).unwrap();
    let mut wrong_signature = records.clone();
    wrong_signature.native_declarations[2].function.return_type = bool_ty.clone();
    let mut required_method = records.clone();
    let native = &mut required_method.native_declarations[0];
    native.declaration = baseline;
    native.function.name = "baseline".into();
    native.function.implementation = CallableImplementation::Native(baseline);
    let mut wrong_result = records.clone();
    wrong_result.native_declarations[3].concrete_result = Some(bool_ty);
    let mut unrelated_self = records.clone();
    let unrelated = child(root, DefinitionKind::Trait, "Unrelated", 0);
    let selected = &mut unrelated_self.native_declarations[0].callable_requirements[0];
    selected.receiver = Ty::SelfType(read);
    selected.interface.declaration = unrelated;
    selected.member = child(unrelated, DefinitionKind::Method, "baseline", 0);
    let mut policy_free = records.clone();
    policy_free.native_declarations[4].function.host_policy = None;
    let mut missing_path = records.clone();
    missing_path.host_paths.clear();
    for (records, reason) in [
        (
            wrong_signature,
            "Native declaration and provider signature disagree",
        ),
        (
            required_method,
            "provider callable is not an authored Native implementation",
        ),
        (
            wrong_result,
            "Native callable requirements or concrete result are not proven",
        ),
        (
            unrelated_self,
            "Native callable requirements or concrete result are not proven",
        ),
        (policy_free, "invalid executable Native declaration"),
        (
            missing_path,
            "Native path operation has no registered provider path",
        ),
    ] {
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(
                &checked,
                &[(owner, &scoped(records))],
                &cancel
            )
            .err(),
            Some(AdmissionError::InvalidModule(reason))
        );
    }
    let fresh = DefinitionContext::new().unwrap();
    let provider = scoped(records).import_into(&fresh, &cancel).unwrap();
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(owner, &provider)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_to_mir(&admitted, &Default::default()).unwrap();

    let bytes = encode_program(&mir, &cancel).unwrap();
    let restored = decode_program(&bytes, &cancel).unwrap();
    let compiled = lower_program_to_bytecode(&restored, &Default::default()).unwrap();
    let program = common::adopt_bytecode(
        &checked.root().definition_context(),
        compiled.into_unverified(),
    );
    let caller = &program.modules[program.root.index()];
    assert_eq!(caller.path_declarations, [path]);
    let get_import = |binding| {
        caller
            .native_imports
            .iter()
            .find(|import| import.binding == binding)
            .unwrap()
    };
    let inherited = get_import(default);
    assert_ne!(inherited.instance.declaration, default);
    assert_eq!(inherited.callables[0].requirement().member, baseline);
    for direct in [overridden, inherent, read_hp] {
        assert_eq!(get_import(direct).instance.declaration, direct);
    }
    let adapted = get_import(produce);
    assert_eq!(
        adapted
            .callables
            .iter()
            .map(|call| call.requirement().member)
            .collect::<Vec<_>>(),
        [default, baseline, default]
    );
    let result = adapted.result_adapter.as_ref().unwrap();
    assert_eq!(result.receiver, adapted.instance.arguments[0]);
    assert_eq!(result.receiver, adapted.callables[0].requirement().receiver);
}
