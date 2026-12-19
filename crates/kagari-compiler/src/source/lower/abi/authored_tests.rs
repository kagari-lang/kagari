use crate::{
    source::{
        admission::{AdmissionError, CheckedCompilation},
        program::lower_program_with_demands,
    },
    tests::common::source_free_compact,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::evidence::Target;
use kagari_exec::declarations::{
    FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFieldRef, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy, host_value_policy,
    },
};

use kagari_sema::{
    compile_input::{native::checked_native_signature, program::SourceInputError},
    db::SemanticDb,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

#[test]
fn authored_executable_provider_materializes_ordered_operations_and_fields() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "caller.kgr",
            include_str!("../../../../tests/fixtures/authored-executable-provider.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = SemanticDb::default();
    let signatures = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let api = checked
        .modules()
        .iter()
        .find(|module| module.lowered.source.module_identity().path_eq(&["api"]))
        .unwrap();
    let file = signatures.module(api.lowered.source.id()).unwrap();
    let identity = file.source().module_identity();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let child = |parent: &DefinitionId, kind, name: &str, occurrence| {
        parent.child(kind, name, occurrence).unwrap()
    };
    let read = child(&root, DefinitionKind::Trait, "Read", 0);
    let override_type = Ty::structure(NominalTy {
        declaration: child(&root, DefinitionKind::Struct, "Override", 0),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let baseline = child(&read, DefinitionKind::Method, "baseline", 0);
    let default = child(&read, DefinitionKind::Method, "sample", 0);
    let implementation = child(&root, DefinitionKind::Impl, "", 0);
    let overridden = child(&implementation, DefinitionKind::Method, "sample", 0);
    let inherent = child(
        &child(&root, DefinitionKind::Impl, "", 1),
        DefinitionKind::Method,
        "raw",
        0,
    );
    let produce = child(&root, DefinitionKind::Function, "produce", 0);
    let read_hp = child(&root, DefinitionKind::Function, "read_hp", 0);
    let snapshot_method = child(
        &child(&root, DefinitionKind::Impl, "", 2),
        DefinitionKind::Method,
        "snapshot",
        0,
    );
    let player = child(&root, DefinitionKind::HostType, "Player", 0);
    let field = child(&player, DefinitionKind::Field, "hp", 0);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let field = HostFieldRef::new(field).unwrap();
    let requirement = |receiver, member| NativeCallableRequirement {
        receiver,
        interface: NominalTy {
            declaration: read.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        },
        member,
        arguments: vec![],
    };
    assert!(matches!(
        checked_native_signature(file, &baseline, &cancel),
        Err(SourceInputError::InvalidModule(_))
    ));
    let native_declarations = [&overridden, &inherent, &produce, &read_hp, &snapshot_method]
        .into_iter()
        .map(|id| {
            let function = checked_native_signature(file, id, &cancel).unwrap();
            let mut native = NativeDeclaration {
                declaration: id.clone(),
                function: FnDecl {
                    implementation: CallableImplementation::Native(id.clone()),
                    signature: function.signature,
                    host_policy: None,
                    method_policy: Default::default(),
                },
                callable_requirements: vec![],
                concrete_result: None,
            };
            if id == &produce {
                let parameter = override_type.clone();
                native.concrete_result = Some(parameter.clone());
                native.callable_requirements = [&default, &baseline, &default]
                    .map(|member| requirement(parameter.clone(), member.clone()))
                    .into();
            } else if id == &read_hp {
                native.function.host_policy = Some(HostCallPolicy {
                    passing: vec![HostPassingStyle::Owned],
                    effects: Default::default(),
                });
            } else if id == &snapshot_method {
                native.function.host_policy = Some(host_value_policy(vec![
                    HostPassingStyle::SharedBorrow,
                    HostPassingStyle::Owned,
                ]));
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
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![FieldDef {
                    host_policy: Some(HostFieldPolicy { readable: true }),
                    visibility: Visibility::Public,
                    name: "hp".into(),
                    ty: i32_ty,
                    mutable: false,
                }],
                variants: vec![],
            },
        }],
        host_fields: vec![field.clone()],
    };
    let mut wrong_signature = records.clone();
    wrong_signature.native_declarations[1]
        .function
        .signature
        .return_type = bool_ty.clone();
    let mut wrong_binding = records.clone();
    wrong_binding.native_declarations[1].function.implementation =
        CallableImplementation::Native(overridden.clone());
    let mut required_method = records.clone();
    let native = &mut required_method.native_declarations[0];
    native.declaration = baseline.clone();
    native.function.signature.name = "baseline".into();
    native.function.implementation = CallableImplementation::Native(baseline.clone());
    let mut wrong_result = records.clone();
    wrong_result.native_declarations[2].concrete_result = Some(bool_ty);
    let mut unrelated_self = records.clone();
    let unrelated = child(&root, DefinitionKind::Trait, "Unrelated", 0);
    let selected = &mut unrelated_self.native_declarations[2].callable_requirements[0];
    selected.receiver = Ty::self_type(read);
    selected.interface.declaration = unrelated.clone();
    selected.member = child(&unrelated, DefinitionKind::Method, "baseline", 0);
    let mut policy_free = records.clone();
    policy_free.native_declarations[3].function.host_policy = None;
    for (records, reason) in [
        (
            wrong_signature,
            "Native declaration and provider signature disagree",
        ),
        (
            wrong_binding,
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
        (unrelated_self, "invalid executable Native declaration"),
        (policy_free, "invalid executable Native declaration"),
    ] {
        assert_eq!(
            CheckedCompilation::from_exact_provider_evidence(
                &checked,
                [(identity, &records)],
                &cancel
            )
            .err(),
            Some(AdmissionError::InvalidModule(reason))
        );
    }
    let provider = records;
    let admitted = CheckedCompilation::from_exact_provider_evidence(
        &checked,
        [(identity, &provider)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&admitted, &Default::default(), None).unwrap();

    let decoded = source_free_compact(&mir, &cancel);
    let program = decoded.program();
    let caller = &program.modules[program.root.index()];
    let [request] = caller.host_fields.as_slice() else {
        panic!("one Host field")
    };
    assert_eq!(request.owner, Ty::host(field.owner().clone()));
    assert_eq!(Some(request.binding.as_ref()), field.field().name());
    let get_import = |binding: &DefinitionId| {
        caller
            .native_imports
            .iter()
            .find(|import| &import.instance.declaration == binding)
            .unwrap()
    };
    assert!(
        caller
            .native_imports
            .iter()
            .all(|import| import.instance.declaration != default)
    );
    for direct in [overridden.clone(), inherent, read_hp] {
        assert_eq!(get_import(&direct).instance.declaration, direct);
    }
    let adapted = get_import(&produce);
    let [first, second, third] = adapted.callbacks.as_slice() else {
        panic!("three selected callbacks")
    };
    assert!(
        matches!(program.target(*first),Some(Target::Native(key)) if key.instance.declaration==overridden)
    );
    assert!(
        matches!(program.target(*second),Some(Target::Script(key)) if key.declaration.name()==baseline.name())
    );
    assert_eq!(
        third, first,
        "repeated selections keep their order and target"
    );
    let (_, result) = program.dispatch(adapted.result_adapter.unwrap()).unwrap();
    assert!(adapted.instance.arguments.is_empty());
    assert_eq!(result.receiver, override_type);
    let snapshot = get_import(&snapshot_method);
    assert_eq!(snapshot.receiver_access, None);
    assert_eq!(snapshot.signature.result, override_type);
    assert_eq!(
        snapshot.signature.params,
        [
            Ty::host(provider.host_schemas[0].declaration.clone()),
            Ty::array(Box::new(Ty::builtin(BuiltinType::I32))),
        ]
    );
    let policy = provider
        .native_declarations
        .iter()
        .find(|native| native.declaration == snapshot_method)
        .unwrap()
        .function
        .host_policy
        .as_ref()
        .unwrap();
    assert_eq!(policy.passing[0], HostPassingStyle::SharedBorrow);
}
