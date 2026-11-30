//! Inspect verified struct layouts and interface identities without executing the program.

use kagari_bytecode::{instruction::BytecodeInstruction, module::CallableTarget};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId},
};
use kagari_compiler::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_contract::types::PublicItem;
use kagari_hir::{
    analysis::AnalysisDatabase,
    compile_input::{
        program::CheckedCompilation,
        provider::{ProviderModule, project_provider_modules},
    },
};
use kagari_mir::verify::{MirVerificationErrorKind, VerifiedMirModule, verify_mir};
use kagari_runtime::native::{
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::{
        NativeInstallation,
        source::{NativeStorageRegistrations, SourceRegistrations},
    },
    storage::NativeStorage,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

const I32: Ty = Ty::Builtin(BuiltinType::I32);

fn main() {
    let cancel = CancellationToken::default();
    let layouts = ModuleIdentity {
        package: PackageId("example".into()),
        path: vec!["layouts".into()],
    };
    let storage = ModuleIdentity {
        package: PackageId("demo".into()),
        path: vec!["storage".into()],
    };
    let packages = PackageEnvironment::new(
        [
            (
                layouts.package.clone(),
                PackageScope {
                    dependency_aliases: [("demo".into(), storage.package.clone())].into(),
                    ..Default::default()
                },
            ),
            (storage.package.clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let sources = SourceDatabase::default()
        .replace_captured(
            [
                (
                    &layouts,
                    "layouts.kgr",
                    include_str!("fixtures/layouts.kgr"),
                ),
                (
                    &storage,
                    "layouts_storage.kgr",
                    include_str!("fixtures/layouts_storage.kgr"),
                ),
            ]
            .into_iter()
            .map(|(module, name, text)| CapturedSource {
                key: name.into(),
                display_name: name.into(),
                module: module.clone(),
                text: text.into(),
            })
            .collect(),
            packages,
            &cancel,
        )
        .unwrap();
    let root = sources.module(&layouts).unwrap().id();
    let storage_file = sources.module(&storage).unwrap().id();
    let mut analysis = AnalysisDatabase::default();
    let signatures = analysis.signatures(sources.clone(), &cancel).unwrap();
    let [provider]: [_; 1] = project_provider_modules(&signatures, [storage_file], &cancel)
        .unwrap()
        .try_into()
        .unwrap();
    // Executable admission needs the storage contract even though no code runs here.
    let installation = install_storage(provider, &cancel);
    let [evidence] = installation.executable_modules().as_ref() else {
        panic!("expected the storage provider contract");
    };
    let snapshot = analysis.snapshot(sources, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let owner = checked
        .root()
        .definitions()
        .lookup_module(&storage)
        .unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(owner, evidence)],
        &cancel,
    )
    .unwrap();
    let mir_program = lower_program_to_mir(&input, &Default::default()).unwrap();
    let ir = mir_program
        .modules()
        .iter()
        .find(|module| &module.identity == mir_program.root())
        .unwrap();
    let definitions = ir.definitions();
    let samples = definitions
        .lookup_child(
            definitions.lookup_root(&storage).unwrap(),
            DefinitionKind::NativeType,
            "Samples",
            0,
        )
        .unwrap();
    assert_eq!(ir.structures.len(), 3);
    inspect_layout(
        ir,
        "External",
        &[],
        &[(
            "storage",
            Ty::NativeObject(NominalTy {
                declaration: samples,
                arguments: vec![I32],
                associated_types: Default::default(),
            }),
            false,
        )],
    );
    inspect_layout(
        ir,
        "Pair",
        &[],
        &[
            ("number", I32, true),
            ("enabled", Ty::Builtin(BuiltinType::Bool), false),
            ("samples", Ty::Array(Box::new(I32)), false),
        ],
    );
    inspect_layout(ir, "Deferred", &[I32], &[("payload", I32, false)]);
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        verify_mir(ir.clone().into_unverified(), &cancelled)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Cancelled,
    );
    let program = lower_program_to_bytecode(&mir_program, &cancel).unwrap();
    let definitions = program.definitions();
    let bytecode = &program.program().modules[program.program().root.index()];
    assert!(bytecode.functions.iter().all(|function| {
        function.identity.as_ref().is_some_and(|identity| {
            definitions.resolve(identity.declaration).unwrap().module() == &bytecode.identity
                && bytecode.function_table[function.id.index()].identity == function.identity
        })
    }));
    let interface = bytecode
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) => Some(table),
            _ => None,
        })
        .expect("checked interface declaration");
    let identity = definitions.resolve(interface.declaration).unwrap();
    assert_eq!(identity.module(), &bytecode.identity);
    assert_eq!(
        identity.segments().next().unwrap().kind,
        DefinitionKind::Impl
    );
    let executable_table = bytecode
        .interface_tables
        .iter()
        .find(|table| table.declaration == interface.declaration)
        .expect("executable interface table");
    assert_eq!(executable_table.methods.len(), 1);
    let method = &executable_table.methods[0];
    assert_eq!(
        definitions
            .resolve(method.method)
            .unwrap()
            .last()
            .unwrap()
            .name,
        "get"
    );
    let CallableTarget::Script(function) = method.target else {
        panic!("script implementation")
    };
    assert_eq!(
        definitions
            .resolve(
                bytecode.functions[function.index()]
                    .identity
                    .as_ref()
                    .unwrap()
                    .declaration
            )
            .unwrap()
            .last()
            .unwrap()
            .name,
        "get"
    );
    // Static generic calls need no boxed table; the explicit Number value above
    // requests the concrete dynamic instance inspected here.
    let generic_table = bytecode
        .interface_tables
        .iter()
        .find(|table| table.declaration != interface.declaration && table.arguments == [I32])
        .expect("specialized generic interface table");
    assert_eq!(generic_table.methods.len(), 1);
    let CallableTarget::Script(function) = generic_table.methods[0].target else {
        panic!("script implementation")
    };
    assert_eq!(
        bytecode.functions[function.index()]
            .identity
            .as_ref()
            .unwrap()
            .arguments,
        [I32]
    );
    println!(
        "interface {} has a stable declaration identity and executable method slot",
        interface.name
    );
    println!(
        "{} executable functions retain their declaration identities",
        bytecode.functions.len()
    );
    let (structure, fields) = bytecode
        .functions
        .iter()
        .flat_map(|f| &f.instructions)
        .find_map(|instruction| {
            if let BytecodeInstruction::MakeStruct {
                structure, fields, ..
            } = instruction
                && bytecode.structures[structure.index()].name(definitions) == Some("Pair")
            {
                Some((structure, fields))
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(
        bytecode.structures[structure.index()]
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["number", "enabled", "samples"]
    );
    assert_eq!(
        fields.len(),
        bytecode.structures[structure.index()].fields.len()
    );
}

fn install_storage(provider: ProviderModule<'_>, cancel: &CancellationToken) -> NativeInstallation {
    let catalog = DeclarationCatalog::from_checked_source(
        [CheckedSourceModule {
            identity: provider.identity.clone(),
            definitions: provider.definitions,
            types: provider.types,
            traits: provider.traits,
            implementations: provider.implementations,
            native_signatures: provider.native_signatures,
        }],
        cancel,
    )
    .unwrap();
    let samples = catalog.named_type(&provider.identity, "Samples").unwrap();
    NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        [],
        SourceRegistrations {
            storage: NativeStorageRegistrations {
                types: vec![(samples, NativeStorage::data::<[i32; 2]>())],
            },
            ..Default::default()
        },
        cancel,
    )
    .unwrap()
}

fn inspect_layout(
    ir: &VerifiedMirModule,
    name: &str,
    arguments: &[Ty],
    fields: &[(&str, Ty, bool)],
) {
    let definitions = ir.definitions();
    let layout = ir
        .structures
        .iter()
        .find(|layout| layout.name(definitions) == Some(name))
        .unwrap();
    let identity = definitions.resolve(layout.declaration).unwrap();
    assert_eq!(identity.module(), &ir.identity);
    assert_eq!(identity.segments().count(), 1);
    assert_eq!(identity.last().unwrap().occurrence, 0);
    assert_eq!(layout.arguments, arguments);
    assert_eq!(layout.fields.len(), fields.len());
    println!("{}::{name}", identity.module());
    for (slot, (field, (name, ty, mutable))) in layout.fields.iter().zip(fields).enumerate() {
        let identity = definitions.resolve(field.declaration).unwrap();
        assert_eq!(identity.segments().count(), 2);
        assert_eq!(identity.last().unwrap().occurrence, 0);
        assert_eq!(
            (field.name.as_str(), &field.ty, field.mutable),
            (*name, ty, *mutable)
        );
        println!(
            "  slot {slot}: {} {:?}, mutable={}",
            field.name, field.ty, field.mutable
        );
    }
}
