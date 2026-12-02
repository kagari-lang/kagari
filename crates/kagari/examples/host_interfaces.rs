//! Pin a public script trait and bind an independently declared Native implementation.
//! Run with `cargo run -p kagari --example host_interfaces --features stdlib`.
#[path = "support/authored.rs"]
mod authored;

use kagari::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::{ArtifactOptions, NativeInputExport},
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
    program::Program,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, map::DefinitionContext, metadata::DefinitionMetadata,
    },
};
use kagari_contract::types::PublicItem;
use kagari_runtime::{
    error::RuntimeError,
    host::{HostError, HostObjectId, HostSchemaEpoch},
    module::entry::ProgramEntry,
    native::{assembly::authoring::PendingBinding, host, installation::source::HostRegistrations},
    value::{kind::ObjectKind, view::ValueView},
};
use kagari_source::package::PackageEnvironment;
use kagari_types::declaration::{
    TypeDeclaration, TypeDef, TypeDefKind,
    host::{
        HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy, PathAccess,
    },
};

const READER: &str = include_str!("host_interfaces/reader.kgr");
const COUNTER: HostObjectId = HostObjectId(7);

fn counter_registration(owner: &ModuleIdentity) -> HostRegistrations {
    let definitions = DefinitionContext::new().unwrap();
    let root = definitions.intern_root(owner).unwrap();
    let declaration = definitions
        .intern_child(root, DefinitionKind::HostType, "Counter", 0)
        .unwrap();
    let schema = TypeDeclaration {
        declaration,
        definition: TypeDef {
            name: "Counter".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Hidden,
                path_access: PathAccess::ReadOnly,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    HostRegistrations {
        types: vec![
            DefinitionMetadata::checked(definitions.snapshot(), schema, &Default::default())
                .unwrap(),
        ],
        paths: vec![],
    }
}

fn counter_bindings(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    let read_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow, HostPassingStyle::Owned],
        effects: Default::default(),
    };
    let read = host::callback(read_policy.clone(), |_, args| {
        let [receiver, amount] = args else {
            return Err(HostError::new("checked Counter receiver and i32 argument"));
        };
        if receiver.kind() != Some(ObjectKind::HostRoot) {
            return Err(HostError::new("checked Counter receiver"));
        }
        let amount = amount
            .as_i32()
            .ok_or_else(|| HostError::new("checked i32 argument"))?;
        Ok(ValueView::from(amount))
    });
    let make_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let make = host::callback(make_policy.clone(), |cx, _| {
        let root = cx
            .runtime()
            .host()
            .root(COUNTER)
            .ok_or_else(|| HostError::new("missing Counter root"))?;
        let value = cx
            .runtime_mut()
            .host_root_value(root)
            .map_err(|error| HostError::new(error.to_string()))?;
        cx.import(&value)
            .map_err(|error| HostError::new(error.to_string()))
    });
    for (target, policy, callback) in [
        (
            NativeTarget::ImplMethod {
                header: "impl Reader for Counter",
                method: "read",
            },
            read_policy,
            read,
        ),
        (NativeTarget::Function { name: "make" }, make_policy, make),
    ] {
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
    bindings
}

fn provider_engine(declarations: &[ModuleDecl; 2], cancel: &CancellationToken) -> KagariEngine {
    let [reader, counter] = declarations;
    let interfaces = reader.identity().package();
    let demo = counter.identity();
    let packages = PackageEnvironment::new(
        [
            (interfaces.clone(), Default::default()),
            (
                demo.package().clone(),
                authored::depends_on([("interfaces", interfaces)]),
            ),
        ]
        .into(),
    )
    .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_and_providers(
            None,
            declarations,
            packages,
            vec![counter_bindings(counter)],
            counter_registration(demo),
            cancel,
        )
        .unwrap();
    builder.build().unwrap()
}

fn emit(
    engine: &KagariEngine,
    root: &ModuleIdentity,
    text: &str,
    declarations: &[ModuleDecl],
    packages: PackageEnvironment,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let (source, file) = authored::capture(root, text, declarations, packages, cancel).unwrap();
    let source = engine
        .prepare_snapshot(source, [root.package()], cancel)
        .unwrap();
    let checked = engine.compile_snapshot(source, file, cancel).unwrap();
    let artifact = engine
        .emit_artifact(
            &checked,
            ArtifactOptions {
                native_input: NativeInputExport::BytecodeOnly,
                ..Default::default()
            },
        )
        .unwrap();
    artifact.records().to_bytes(artifact.definitions()).unwrap()
}

fn decode(bytes: &[u8], cancel: &CancellationToken) -> Program {
    let artifact = BytecodeArtifact::from_bytes(bytes).unwrap();
    let program = Program::from_artifact(artifact, &Default::default(), cancel).unwrap();
    assert!(program.bytecode().source_package().is_none());
    program
}

fn reader_contract(
    program: &Program,
    owner: &ModuleIdentity,
    definitions: &DefinitionContext,
) -> PublicItem {
    let bytecode = program.bytecode();
    let module = bytecode
        .modules()
        .iter()
        .find(|module| &module.identity == owner)
        .unwrap();
    let reader = module
        .public_items
        .iter()
        .find(|item| matches!(item, PublicItem::Trait(trait_) if trait_.name == "Reader"))
        .unwrap();
    DefinitionMetadata::checked(
        bytecode.definitions().clone(),
        reader.clone(),
        &Default::default(),
    )
    .unwrap()
    .import_into(definitions, &Default::default())
    .unwrap()
    .into_records()
}

fn main() {
    let cancel = Default::default();
    let reader = authored::module("interfaces", &[]);
    let demo = authored::module("demo", &[]);
    let client = authored::module("host-interfaces-client", &[]);
    let declarations = [
        ModuleDecl::from_source(reader.clone(), READER).unwrap(),
        ModuleDecl::from_source(demo.clone(), include_str!("host_interfaces/provider.kgr"))
            .unwrap(),
    ];
    // Publish the trait without the Host provider or application present.
    let mut builder = KagariEngine::builder().unwrap();
    builder.install_standard_library(None, &cancel).unwrap();
    let author = builder.build().unwrap();
    let pinned = emit(
        &author,
        &reader,
        READER,
        &[],
        PackageEnvironment::new([(reader.package().clone(), Default::default())].into()).unwrap(),
        &cancel,
    );
    let stdlib = author.native_installation().clone();
    drop(author);
    let packages = PackageEnvironment::new(
        [
            (reader.package().clone(), Default::default()),
            (
                demo.package().clone(),
                authored::depends_on([("interfaces", reader.package())]),
            ),
            (
                client.package().clone(),
                authored::depends_on([("interfaces", reader.package()), ("demo", demo.package())]),
            ),
        ]
        .into(),
    )
    .unwrap();
    let bytes = emit(
        &provider_engine(&declarations, &cancel),
        &client,
        include_str!("host_interfaces/script.kgr"),
        &declarations,
        packages,
        &cancel,
    );
    // Decode independently and compare the verified contracts in one definition scope.
    let definitions = DefinitionContext::new().unwrap();
    let program = decode(&bytes, &cancel);
    assert_eq!(
        reader_contract(&program, &reader, &definitions),
        reader_contract(&decode(&pinned, &cancel), &reader, &definitions)
    );

    // The consumer uses a fresh installation, not the engine that emitted the application.
    let installation = provider_engine(&declarations, &cancel)
        .native_installation()
        .clone();
    let error = stdlib
        .runtime(Default::default())
        .load_program(&program, Default::default())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("external type dependency lacks its exact installed contract"),
        "{error}"
    );
    let context = ExecutionContext {
        jit_policy: JitPolicy::Disabled,
        ..Default::default()
    };
    let mut runtime = installation.runtime(Default::default());
    let ty = runtime.types().get_by_name("demo::Counter").unwrap().id;
    runtime
        .register_host_root(COUNTER, ty, HostSchemaEpoch::new(0))
        .unwrap();
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let result = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    let value = result.return_value.as_i32().expect("checked i32 result");
    assert_eq!(value, 42);
    println!("static + dynamic host interface result: {value:?}");
}
