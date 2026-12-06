//! Explicit Kagari trait registration can use a Rust trait as its callback body.
//! Run with `cargo run -p kagari-stdlib --example host_trait_table`.
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_to_mir},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration,
        callable::{CallableImplementation, MethodPolicy},
        module::ModuleDecl,
        reference::ReferenceAccess,
    },
    exec_types::PublicItem,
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
use kagari_sema::{
    analysis::{AnalysisDatabase, signatures::SignatureSnapshot},
    compile_input::provider::project_provider_modules,
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::ty::TyKind;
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
    let [(declaration, get)] = provider.native_signatures.as_slice() else {
        panic!("one Native method")
    };
    assert_eq!(get.signature.name, "get");
    let binding = NativeDeclaration {
        declaration: declaration.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: MethodPolicy {
                receiver_access: Some(ReferenceAccess::Shared),
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            signature: get.signature.clone(),
        },
        path_operation: None,
        concrete_result: None,
        callable_requirements: vec![],
    };
    let demo = provider.identity.clone();
    let catalog = DeclarationCatalog::from_checked_source(
        [CheckedSourceModule {
            identity: provider.identity,
            types: provider.types,
            traits: provider.traits,
            implementations: provider.implementations,
            native_signatures: provider.native_signatures,
        }],
        cancel,
    )?;
    let counter = catalog.checked_named_type(&demo, "Counter")?;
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
                types: vec![(counter, NativeStorage::data::<Counter>())],
            },
            ..Default::default()
        },
        cancel,
    )?;
    // Runtime binding requires the sealed storage contract, not the authoring header.
    let [provider] = installation.executable_modules().as_ref() else {
        panic!("one executable provider")
    };
    let [storage] = provider.native_storage.as_slice() else {
        panic!("one sealed Native storage contract")
    };
    let mut declarations = ModuleDecl::new(demo);
    declarations.types.push(storage.definition.clone());
    let counter = TypeRef::from_module(&declarations, "Counter")?;
    Ok((installation, counter))
}

fn compile_example(
    demo: &ModuleIdentity,
) -> Result<(Vec<u8>, NativeInstallation, TypeRef), Box<dyn Error>> {
    let cancel = CancellationToken::default();
    let client = ModuleIdentity::root("trait-table");
    let packages = PackageEnvironment::new(
        [
            (demo.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("demo".into(), demo.package().clone())].into(),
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
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(demo, evidence)],
        &cancel,
    )
    .expect("checked provider evidence");
    let mir = lower_program_to_mir(&admitted, &Default::default()).expect("checked MIR");
    let bytecode = lower_program_to_bytecode(&mir, &Default::default()).expect("checked bytecode");
    // The artifact contains declarations and checked trait tables, never Rust code.
    let artifact = KbcArtifact::from_verified(bytecode, Default::default(), &Default::default())?;
    let bytes = artifact.to_bytes()?;
    Ok((bytes, installation, counter))
}

fn main() -> Result<(), Box<dyn Error>> {
    let demo = ModuleIdentity::root("demo");
    let (bytes, installation, counter) = compile_example(&demo)?;
    let decoded = KbcArtifact::from_bytes(&bytes)?;
    let verified = decoded.into_verified(&Default::default(), &Default::default())?;
    let mut runtime = installation.runtime(Default::default());
    let loaded_program = runtime.load_verified_program(
        "trait-table",
        VerifiedProgram::from_bytecode(verified.into_bytecode()),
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
                    let TyKind::Trait(interface) = table.trait_type.kind() else {
                        return false;
                    };
                    let trait_id = &interface.declaration;
                    if trait_id.module() != &demo || trait_id.name() != Some("Readable") {
                        return false;
                    }
                    let [get] = table.methods.as_slice() else {
                        panic!("one Readable method")
                    };
                    assert_eq!(get.signature.name, "get");
                    let CallableImplementation::Native(declaration) = &get.implementation else {
                        panic!("get must link to a Native callback")
                    };
                    assert_eq!(declaration.module(), &demo);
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
