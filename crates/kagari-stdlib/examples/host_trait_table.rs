//! Explicit Kagari trait registration can use a Rust trait as its callback body.
//! Run with `cargo run -p kagari-stdlib --example host_trait_table`.
use kagari_bytecode::artifact::KbcArtifact;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, map::DefinitionContext, metadata::DefinitionMetadata},
};
use kagari_compiler::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_contract::types::PublicItem;
use kagari_hir::{
    analysis::{AnalysisDatabase, signatures::SignatureSnapshot},
    compile_input::{program::CheckedCompilation, provider::project_provider_modules},
};
use kagari_runtime::{
    module::VerifiedProgram,
    native::{
        assembly::authoring::PendingBinding,
        catalog::{DeclarationCatalog, source::CheckedSourceModule},
        installation::{
            NativeInstallation,
            source::{NativeStorageRegistrations, SourceRegistrations},
        },
        payload::Opaque,
        storage::NativeStorage,
        typed::{NativeContext, loans::LoanContext},
        types::TypeRef,
    },
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    callable::CallableImplementation, declaration::NativeDeclaration, reference::ReferenceAccess,
    ty::Ty,
};
use std::error::Error;

kagari_runtime::native_data! { struct Counter { value: i32 } }

trait RustReadable {
    fn read(&self) -> i32;
}

impl RustReadable for Counter {
    fn read(&self) -> i32 {
        self.value
    }
}

fn prepare_provider(
    signatures: &SignatureSnapshot,
    file: FileId,
    cancel: &CancellationToken,
) -> Result<(NativeInstallation, TypeRef), Box<dyn Error>> {
    let [provider]: [_; 1] = project_provider_modules(signatures, [file], cancel)
        .expect("checked Readable provider")
        .try_into()
        .expect("one provider module");
    let [get] = provider.native_signatures.as_slice() else {
        panic!("one Native method")
    };
    let mut get = get.clone();
    assert_eq!(get.name, "get");
    let CallableImplementation::Native(declaration) = get.implementation else {
        unreachable!("projected Native method")
    };
    get.method_policy.receiver_access = Some(ReferenceAccess::Shared);
    let binding = DefinitionMetadata::checked(
        provider.definitions.clone(),
        NativeDeclaration {
            declaration,
            function: get,
            path_operation: None,
            concrete_result: None,
            callable_requirements: vec![],
        },
        cancel,
    )?;
    let demo = provider.identity.clone();
    let catalog = DeclarationCatalog::from_checked_source(
        [CheckedSourceModule {
            identity: provider.identity,
            definitions: provider.definitions,
            types: provider.types,
            traits: provider.traits,
            implementations: provider.implementations,
            native_signatures: provider.native_signatures,
        }],
        cancel,
    )?;
    let counter = catalog.named_type(&demo, "Counter")?;
    // The authored impl exposes `get`; Rust supplies only storage and the checked loan callback.
    let read =
        PendingBinding::implementation(|_: &mut LoanContext<'_>, (counter,): (&Counter,)| {
            Ok(RustReadable::read(counter))
        });
    let installation = NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        [(binding, read)],
        SourceRegistrations {
            storage: NativeStorageRegistrations {
                types: vec![(counter.clone(), NativeStorage::data::<Counter>())],
            },
            ..Default::default()
        },
        cancel,
    )?;
    Ok((installation, counter))
}

fn compile_example(
    demo: &ModuleIdentity,
) -> Result<(Vec<u8>, NativeInstallation, TypeRef), Box<dyn Error>> {
    let cancel = CancellationToken::default();
    let client = ModuleIdentity {
        package: PackageId("trait-table".into()),
        path: vec![],
    };
    let packages = PackageEnvironment::new(
        [
            (demo.package.clone(), PackageScope::default()),
            (
                client.package.clone(),
                PackageScope {
                    dependency_aliases: [("demo".into(), demo.package.clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )?;
    let mut sources = SourceDatabase::default();
    let input = sources.replace_captured(
        [
            (
                demo.clone(),
                "host-trait-provider.kgr",
                include_str!("host-trait-provider.kgr"),
            ),
            (
                client.clone(),
                "host-trait-table.kgr",
                include_str!("host-trait-table.kgr"),
            ),
        ]
        .into_iter()
        .map(|(module, name, text)| CapturedSource {
            key: name.into(),
            display_name: name.into(),
            module,
            text: text.into(),
        })
        .collect(),
        packages,
        &cancel,
    )?;
    let root = input.module(&client).expect("captured client").id();
    let provider = input.module(demo).expect("captured provider").id();
    let mut analysis = AnalysisDatabase::default();
    let signatures = analysis.signatures(input.clone(), &cancel)?;
    let (installation, counter) = prepare_provider(&signatures, provider, &cancel)?;
    let snapshot = analysis.snapshot(input, &cancel)?;
    let checked = snapshot
        .check_program(root, &cancel)
        .expect("checked explicit trait impl");
    let [evidence] = installation.executable_modules().as_ref() else {
        panic!("one executable provider")
    };
    let handle = checked
        .root()
        .definitions()
        .lookup_module(demo)
        .expect("checked provider owner");
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(handle, evidence)],
        &cancel,
    )
    .expect("checked provider evidence");
    let mir = lower_program_to_mir(&admitted, &Default::default()).expect("checked MIR");
    let bytecode = lower_program_to_bytecode(&mir, &Default::default()).expect("checked bytecode");
    // The artifact contains declarations and checked trait tables, never Rust code.
    let artifact = KbcArtifact::from_verified(bytecode, Default::default(), &Default::default())?;
    let bytes = artifact.records().to_bytes(artifact.definitions())?;
    Ok((bytes, installation, counter))
}

fn main() -> Result<(), Box<dyn Error>> {
    let demo = ModuleIdentity {
        package: PackageId("demo".into()),
        path: vec![],
    };
    let (bytes, installation, counter) = compile_example(&demo)?;
    let decoded = KbcArtifact::from_bytes(&bytes)?;
    let definitions = DefinitionContext::new()?;
    let decoded = decoded.import_into(&definitions, &Default::default())?;
    decoded.records().validate_for_loader(
        &Default::default(),
        &definitions,
        &Default::default(),
    )?;
    let (snapshot, decoded) = decoded.into_parts();
    let mut runtime = installation.runtime(Default::default());
    let loaded_program = runtime.load_verified_program(
        "trait-table",
        VerifiedProgram::new(
            DefinitionMetadata::checked(snapshot, decoded.program, &Default::default())?,
            &definitions,
        )?,
    )?;
    let loaded = runtime.select_program(&loaded_program)?;
    let tables: usize = loaded
        .members()
        .map(|member| {
            member
                .bytecode
                .public_items
                .iter()
                .filter(|item| {
                    let PublicItem::InterfaceTable(table) = item else {
                        return false;
                    };
                    let Ty::Trait(interface) = &table.trait_type else {
                        return false;
                    };
                    let definitions = member.definitions();
                    let Ok(trait_id) = definitions.resolve(interface.declaration) else {
                        return false;
                    };
                    if trait_id.module() != &demo
                        || !trait_id.last().is_some_and(|part| part.name == "Readable")
                    {
                        return false;
                    }
                    let [get] = table.methods.as_slice() else {
                        panic!("one Readable method")
                    };
                    assert_eq!(get.name, "get");
                    let CallableImplementation::Native(declaration) = get.implementation else {
                        panic!("get must link to a Native callback")
                    };
                    assert_eq!(definitions.resolve(declaration).unwrap().module(), &demo);
                    assert_eq!(
                        get.method_policy.receiver_access,
                        Some(ReferenceAccess::Shared)
                    );
                    true
                })
                .count()
        })
        .sum();
    assert_eq!(tables, 1);
    runtime.collect_garbage()?;
    let baseline = runtime.gc_stats().root_registrations;
    let descriptor = runtime.bind_native_type::<Counter>(&loaded_program.root(), &counter, &[])?;
    let owned = descriptor.create(
        &mut NativeContext::new(&mut runtime, &loaded)?,
        Counter { value: 42 },
    )?;
    let read = runtime.bind_function::<(Opaque<Counter>,), i32>(&loaded_program.root(), "read")?;
    assert_eq!(runtime.call(&read, (owned.clone(),))?, 42);
    drop((owned, descriptor, read));
    runtime.collect_garbage()?;
    assert_eq!(runtime.gc_stats().root_registrations, baseline);
    println!("linked one explicit Kagari trait impl; its Rust trait callback returned 42");
    Ok(())
}
