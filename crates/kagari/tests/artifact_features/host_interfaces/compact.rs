use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::{CompactArtifact, PackageBytes},
    verify::VerifiedCompactProgram,
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::compact::{
    CompactProviders, Engine, HostCtx, HostDeclaration, HostFn, HostPackage, HostSchema,
    NativeFault, NativeRef, SharedHost,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{
    slice,
    sync::{Arc, Mutex},
};

pub const READER: &str = include_str!("../../fixtures/host_interfaces/reader.kgr");
pub const COUNTER: &str = include_str!("../../fixtures/host_interfaces/counter.kgr");
pub const CLIENT: &str = include_str!("../../fixtures/host_interfaces/client.kgr");

pub struct Counter;

impl HostDeclaration for Counter {
    fn declaration() -> DefinitionId {
        demo()
            .child(DefinitionKind::HostType, "Counter", 0)
            .unwrap()
    }
}

pub type Trace = Arc<Mutex<Vec<i32>>>;

pub struct Read;

impl HostFn for Read {
    type Args = (SharedHost<Counter, Trace>, i32);
    type Output = i32;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver, amount): (NativeRef<'call, SharedHost<Counter, Trace>>, i32),
    ) -> Result<i32, NativeFault> {
        ctx.read(&receiver, |trace| trace.lock().unwrap().push(amount))?;
        Ok(amount)
    }
}

pub struct ReadWide;

impl HostFn for ReadWide {
    type Args = <Read as HostFn>::Args;
    type Output = i64;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver, amount): (NativeRef<'call, SharedHost<Counter, Trace>>, i32),
    ) -> Result<i64, NativeFault> {
        ctx.read(&receiver, |trace| trace.lock().unwrap().push(amount))?;
        Ok(i64::from(amount))
    }
}

/// Capture authoring evidence and encode the stripped client independently
/// of the runtime registration of Rust thunks.
pub fn emit(
    interface_path: &[&str],
    traits: &str,
    provider: &str,
    client: &str,
    evidence: ExecutableModule,
    cancel: &CancellationToken,
) -> Vec<PackageBytes> {
    let interfaces = ModuleIdentity::new("interfaces", interface_path).unwrap();
    let client_owner = ModuleIdentity::root("host-interface");
    let demo = &evidence.identity;
    let packages = PackageEnvironment::new(
        [
            (interfaces.package().clone(), Default::default()),
            (
                demo.package().clone(),
                dependency_scope(&[("interfaces", &interfaces)]),
            ),
            (
                client_owner.package().clone(),
                dependency_scope(&[("interfaces", &interfaces), ("demo", demo)]),
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |files: &[(&ModuleIdentity, &str)]| {
        SourceDatabase::default()
            .replace_captured(
                files
                    .iter()
                    .map(|(owner, source)| CapturedSource {
                        key: format!("memory://{owner}.kgr"),
                        display_name: format!("{owner}.kgr"),
                        module: (*owner).clone(),
                        text: (*source).into(),
                    })
                    .collect(),
                packages.clone(),
                cancel,
            )
            .unwrap()
    };
    let providers = capture(&[(&interfaces, traits), (demo, provider)]);
    let sources = capture(&[(&client_owner, client)]);
    let entry = sources.module(&client_owner).unwrap().id();
    let session = SourceSession::core(None, cancel)
        .unwrap()
        .with_providers(providers, vec![evidence], cancel)
        .unwrap();
    let checked = session.compile_snapshot(sources, entry, cancel).unwrap();
    export(&checked, Default::default())
        .unwrap()
        .to_packages(cancel)
        .unwrap()
}

pub fn decode(files: &[PackageBytes], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (root, rest) = files.split_first().unwrap();
    let dependencies: Vec<_> = rest.iter().map(|file| file.bytes.as_slice()).collect();
    let artifact =
        CompactArtifact::from_bytes_with_dependencies(&root.bytes, &dependencies, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.into_parts().0
}

fn dependency_scope(dependencies: &[(&str, &ModuleIdentity)]) -> PackageScope {
    PackageScope {
        dependency_aliases: dependencies
            .iter()
            .map(|(alias, owner)| ((*alias).into(), owner.package().clone()))
            .collect(),
        ..Default::default()
    }
}

pub fn demo() -> DefinitionId {
    DefinitionId::root(ModuleIdentity::root("demo")).unwrap()
}

fn host_type(declaration: DefinitionId, ownership: HostTypeOwnership) -> TypeDeclaration {
    TypeDeclaration {
        definition: TypeDef {
            name: declaration.name().unwrap().into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership,
                reflection: HostReflectionPolicy::Hidden,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
        declaration,
    }
}

fn param(name: &str, ty: Ty) -> Param {
    Param {
        name: name.into(),
        ty,
        mutable: false,
    }
}

fn read_declaration(
    declaration: DefinitionId,
    parameters: Vec<Param>,
    result: Ty,
    passing: Vec<HostPassingStyle>,
) -> NativeDeclaration {
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: declaration.name().unwrap().into(),
                params: parameters,
                return_type: result,
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            method_policy: Default::default(),
            host_policy: Some(HostCallPolicy {
                passing,
                effects: Default::default(),
            }),
        },
        declaration,
        concrete_result: None,
        callable_requirements: vec![],
    }
}

pub fn counter_evidence(result: BuiltinType, with_record: bool) -> ExecutableModule {
    let root = demo();
    let read = root
        .child(DefinitionKind::Impl, "", 0)
        .and_then(|id| id.child(DefinitionKind::Method, "read", 0))
        .unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let counter = Counter::declaration();
    let receiver = Ty::host(counter.clone());
    let passing = [HostPassingStyle::SharedBorrow, HostPassingStyle::Owned];
    let mut native_declarations = vec![read_declaration(
        read,
        vec![
            param("self", receiver.clone()),
            param("amount", i32_ty.clone()),
        ],
        Ty::builtin(result),
        passing.to_vec(),
    )];
    if with_record {
        native_declarations.push(read_declaration(
            root.child(DefinitionKind::Function, "record", 0).unwrap(),
            vec![param("counter", receiver), param("amount", i32_ty.clone())],
            i32_ty,
            passing.to_vec(),
        ));
    }
    ExecutableModule {
        identity: root.module().clone(),
        native_declarations,
        native_storage: vec![],
        host_schemas: vec![host_type(counter, HostTypeOwnership::HostRoot)],
        host_fields: vec![],
    }
}

pub fn bound_evidence() -> ExecutableModule {
    let root = demo();
    let other = root.child(DefinitionKind::HostType, "Other", 0).unwrap();
    let number = root
        .child(DefinitionKind::Impl, "", 0)
        .and_then(|id| id.child(DefinitionKind::Method, "number", 0))
        .unwrap();
    ExecutableModule {
        identity: root.module().clone(),
        native_declarations: vec![read_declaration(
            number,
            vec![param("self", Ty::host(other.clone()))],
            Ty::builtin(BuiltinType::I32),
            vec![HostPassingStyle::SharedBorrow],
        )],
        native_storage: vec![],
        host_schemas: vec![
            host_type(Counter::declaration(), HostTypeOwnership::HostRoot),
            host_type(other, HostTypeOwnership::Opaque),
        ],
        host_fields: vec![],
    }
}

pub fn reentry_evidence() -> ExecutableModule {
    let mut evidence = counter_evidence(BuiltinType::I32, false);
    evidence.native_declarations[0]
        .function
        .host_policy
        .as_mut()
        .unwrap()
        .effects = HostFunctionEffects {
        may_allocate: true,
        may_trap: true,
        may_call_host_services: true,
        may_mutate_host_state: true,
        ..Default::default()
    };
    let mut touch = read_declaration(
        demo().child(DefinitionKind::Function, "touch", 0).unwrap(),
        vec![param("counter", Ty::host(Counter::declaration()))],
        Ty::builtin(BuiltinType::I32),
        vec![HostPassingStyle::UniqueBorrow],
    );
    touch
        .function
        .host_policy
        .as_mut()
        .unwrap()
        .effects
        .may_mutate_host_state = true;
    evidence.native_declarations.push(touch);
    evidence
}

pub fn nested_evidence() -> ExecutableModule {
    let mut evidence = counter_evidence(BuiltinType::I32, false);
    let read = &mut evidence.native_declarations[0].function;
    read.signature.return_type = Ty::tuple(vec![
        Ty::host(Counter::declaration()),
        Ty::builtin(BuiltinType::I32),
    ]);
    read.host_policy.as_mut().unwrap().effects.may_allocate = true;
    evidence
}

pub fn install<N: HostFn>(
    evidence: ExecutableModule,
    cancel: &CancellationToken,
) -> (Engine, Arc<HostSchema>) {
    HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(&evidence),
        cancel,
        |package| {
            let schema = package.bind_type::<Trace>(&Counter::declaration())?;
            package.bind_host_native::<N>(&evidence.native_declarations[0].declaration)?;
            if let Some(record) = evidence.native_declarations.get(1) {
                package.bind_host_native::<Read>(&record.declaration)?;
            }
            Ok(schema)
        },
    )
    .unwrap()
}
