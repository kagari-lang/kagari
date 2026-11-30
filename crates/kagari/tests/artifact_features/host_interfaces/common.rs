use kagari::{
    BytecodeArtifact,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
};
use kagari_bytecode::program::ModuleRef;
use kagari_common::identity::{
    DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity, PackageId,
    map::DefinitionContext, metadata::DefinitionMetadata, table::DefinitionId,
};
use kagari_runtime::{
    Runtime,
    error::{RuntimeError, RuntimeErrorKind},
    host::{HostCallContext, HostError, HostObjectId, HostRootHandle, HostSchemaEpoch},
    module::ExecutableModule,
    native::{
        assembly::authoring::PendingBinding, binding::NativeBinding, host,
        installation::source::HostRegistrations,
    },
    value::{kind::ObjectKind, view::ValueView},
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::declaration::{
    TypeDeclaration, TypeDef, TypeDefKind,
    host::{
        HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy, PathAccess,
    },
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

pub const COUNTER: HostObjectId = HostObjectId(7);
const READER: &str = include_str!("../../fixtures/host_interfaces/reader.kgr");
const PROVIDER: &str = include_str!("../../fixtures/host_interfaces/counter.kgr");

type Read = dyn for<'call> Fn(
        &mut HostCallContext<'call>,
        &[ValueView<'call>],
    ) -> Result<ValueView<'call>, HostError>
    + Send
    + Sync;

pub struct Config {
    pub client: &'static str,
    pub traits: &'static str,
    pub provider: &'static str,
    pub interface_path: &'static [&'static str],
    pub read_impl: &'static str,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client: include_str!("../../fixtures/host_interfaces/client.kgr"),
            traits: READER,
            provider: PROVIDER,
            interface_path: &[],
            read_impl: "impl Reader for Counter",
        }
    }
}

pub struct Fixture {
    pub artifact: DefinitionMetadata<BytecodeArtifact>,
    pub trace: Arc<Mutex<Vec<i32>>>,
    engine: KagariEngine,
    provider: Provider,
    read_impl: &'static str,
    read: Arc<Read>,
}

impl Fixture {
    pub fn new(
        config: Config,
        read: impl for<'call> Fn(
            &mut HostCallContext<'call>,
            &[ValueView<'call>],
        ) -> Result<ValueView<'call>, HostError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let provider = Provider::new(config.interface_path, config.traits, config.provider);
        let trace = Arc::new(Mutex::new(Vec::new()));
        let read: Arc<Read> = Arc::new(read);
        let engine = counter_engine(&provider, config.read_impl, trace.clone(), read.clone());
        let artifact = provider.compile(&engine, config.client);
        assert!(
            trace.lock().unwrap().is_empty(),
            "cold compilation called Rust"
        );
        Self {
            engine,
            artifact,
            trace,
            provider,
            read_impl: config.read_impl,
            read,
        }
    }

    pub fn compile(&self, client: &str) -> DefinitionMetadata<BytecodeArtifact> {
        self.provider.compile(&self.engine, client)
    }

    pub fn decoded_artifact(&self) -> DefinitionMetadata<BytecodeArtifact> {
        let bytes = self
            .artifact
            .records()
            .to_bytes(self.artifact.definitions())
            .unwrap();
        BytecodeArtifact::from_bytes(&bytes).unwrap()
    }

    pub fn provider_owner(&self) -> &ModuleIdentity {
        self.provider.demo().identity()
    }

    pub fn runtime(&self) -> Runtime {
        // The receiver seals the provider again without seeing the application or its artifact.
        counter_engine(
            &self.provider,
            self.read_impl,
            self.trace.clone(),
            self.read.clone(),
        )
        .native_installation()
        .runtime(Default::default())
    }

    pub fn table_owner(&self, loaded: &ExecutableModule) -> ExecutableModule {
        let slot = loaded
            .verified_program()
            .modules()
            .iter()
            .position(|module| &module.identity == self.provider_owner())
            .unwrap();
        loaded.member(ModuleRef::new(slot)).unwrap()
    }

    pub fn method(&self, loaded: &ExecutableModule) -> DefinitionId {
        let method = DefinitionPath {
            module: self.provider.declarations[0].identity().clone(),
            path: vec![
                DefinitionPathSegment {
                    kind: DefinitionKind::Trait,
                    name: "Reader".into(),
                    occurrence: 0,
                },
                DefinitionPathSegment {
                    kind: DefinitionKind::Method,
                    name: "read".into(),
                    occurrence: 0,
                },
            ],
        };
        loaded.definitions().lookup(&method).unwrap()
    }
}

pub struct Provider {
    declarations: [ModuleDecl; 2],
}

impl Provider {
    pub fn new(interface_path: &[&str], traits: &str, demo: &str) -> Self {
        Self {
            declarations: [
                ModuleDecl::from_source(module("interfaces", interface_path), traits).unwrap(),
                ModuleDecl::from_source(module("demo", &[]), demo).unwrap(),
            ],
        }
    }

    pub fn demo(&self) -> &ModuleDecl {
        &self.declarations[1]
    }

    pub fn engine(
        &self,
        bindings: NativeBindings<'_>,
        types: Vec<DefinitionMetadata<TypeDeclaration>>,
    ) -> KagariEngine {
        let mut builder = KagariEngine::builder().unwrap();
        builder
            .install_source_providers(
                &self.declarations,
                self.packages(None),
                vec![bindings],
                HostRegistrations {
                    types,
                    paths: vec![],
                },
                &Default::default(),
            )
            .unwrap();
        builder.build().unwrap()
    }

    pub fn compile(
        &self,
        engine: &KagariEngine,
        client: &str,
    ) -> DefinitionMetadata<BytecodeArtifact> {
        let root = module("host-interface", &[]);
        let documents = [(&root, client)]
            .into_iter()
            .chain(
                self.declarations
                    .iter()
                    .map(|doc| (doc.identity(), doc.text())),
            )
            .map(|(module, text)| CapturedSource {
                key: format!("memory://{module}.kgr"),
                display_name: format!("{module}.kgr"),
                module: module.clone(),
                text: text.into(),
            })
            .collect();
        let cancel = Default::default();
        let snapshot = SourceDatabase::default()
            .replace_captured(documents, self.packages(Some(&root.package)), &cancel)
            .unwrap();
        let file = snapshot.module(&root).unwrap().id();
        let checked = engine.compile_snapshot(snapshot, file, &cancel).unwrap();
        engine.emit_artifact(&checked, Default::default()).unwrap()
    }

    fn packages(&self, client: Option<&PackageId>) -> PackageEnvironment {
        let [interfaces, demo] = &self.declarations;
        let interfaces = &interfaces.identity().package;
        let demo = &demo.identity().package;
        let mut scopes = [
            (interfaces.clone(), PackageScope::default()),
            (demo.clone(), depends_on([("interfaces", interfaces)])),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>();
        if let Some(client) = client {
            scopes.insert(
                client.clone(),
                depends_on([("interfaces", interfaces), ("demo", demo)]),
            );
        }
        PackageEnvironment::new(scopes).unwrap()
    }
}

fn module(package: &str, path: &[&str]) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(package.into()),
        path: path.iter().map(|&name| name.into()).collect(),
    }
}

fn depends_on<const N: usize>(dependencies: [(&str, &PackageId); N]) -> PackageScope {
    PackageScope {
        dependency_aliases: dependencies
            .into_iter()
            .map(|(alias, package)| (alias.into(), package.clone()))
            .collect(),
        ..Default::default()
    }
}

pub fn host_type(
    owner: &ModuleIdentity,
    name: &str,
    ownership: HostTypeOwnership,
    path_access: PathAccess,
) -> DefinitionMetadata<TypeDeclaration> {
    let definitions = DefinitionContext::new().unwrap();
    let root = definitions.intern_root(owner).unwrap();
    let declaration = definitions
        .intern_child(root, DefinitionKind::HostType, name, 0)
        .unwrap();
    DefinitionMetadata::checked(
        definitions.snapshot(),
        TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: name.into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership,
                    reflection: HostReflectionPolicy::Hidden,
                    path_access,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        },
        &Default::default(),
    )
    .unwrap()
}

pub fn counter_type(owner: &ModuleIdentity) -> DefinitionMetadata<TypeDeclaration> {
    host_type(
        owner,
        "Counter",
        HostTypeOwnership::HostRoot,
        PathAccess::ReadOnly,
    )
}

pub fn bind_host(
    bindings: &mut NativeBindings<'_>,
    target: NativeTarget<'_>,
    policy: HostCallPolicy,
    callback: NativeBinding,
) {
    bindings
        .bind_contract(
            target,
            move |signature, _| {
                DefinitionMetadata::checked(
                    signature.definitions().clone(),
                    NativeCallableContract {
                        host_policy: Some(policy),
                        ..Default::default()
                    },
                    &Default::default(),
                )
                .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
            },
            PendingBinding::implementation(callback),
        )
        .unwrap();
}

fn counter_engine(
    provider: &Provider,
    read_impl: &str,
    trace: Arc<Mutex<Vec<i32>>>,
    read: Arc<Read>,
) -> KagariEngine {
    let demo = provider.demo();
    let mut bindings = NativeBindings::new(demo);
    let read_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow, HostPassingStyle::Owned],
        effects: HostFunctionEffects {
            may_allocate: true,
            may_trap: true,
            may_call_host_services: true,
            may_mutate_host_state: true,
            ..Default::default()
        },
    };
    let calls = trace.clone();
    let read = host::callback(read_policy.clone(), move |cx, args| {
        let [receiver, amount] = args else {
            panic!("checked host arguments")
        };
        assert_eq!(receiver.kind(), Some(ObjectKind::HostRoot));
        calls
            .lock()
            .unwrap()
            .push(amount.as_i32().expect("checked host scalar"));
        let root = cx.runtime().host().root(COUNTER).unwrap();
        assert_eq!(
            cx.borrows()
                .borrow_unique(root.object_id(), root.type_id())
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::HostBorrowConflict
        );
        read(cx, args)
    });
    bind_host(
        &mut bindings,
        NativeTarget::ImplMethod {
            header: read_impl,
            method: "read",
        },
        read_policy,
        read,
    );

    let make_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let make = host::callback(make_policy.clone(), move |cx, _| {
        trace.lock().unwrap().push(0);
        let root = cx.runtime().host().root(COUNTER).unwrap();
        let root = cx.runtime_mut().host_root_value(root).unwrap();
        cx.import(&root)
            .map_err(|error| HostError::new(error.to_string()))
    });
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "make" },
        make_policy,
        make,
    );
    provider.engine(bindings, vec![counter_type(demo.identity())])
}

pub fn output_installation(provider: &str) -> Runtime {
    let provider = Provider::new(&[], READER, provider);
    counter_engine(
        &provider,
        "impl Reader for Counter",
        Default::default(),
        Arc::new(|_, _| panic!("load called Rust")),
    )
    .native_installation()
    .runtime(Default::default())
}

pub fn register_root(runtime: &mut Runtime) -> HostRootHandle {
    let ty = runtime.types().get_by_name("demo::Counter").unwrap().id;
    runtime
        .register_host_root(COUNTER, ty, HostSchemaEpoch::new(0))
        .unwrap()
}
