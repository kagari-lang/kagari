//! Inspect verified struct layouts and interface identities without executing the program.

use kagari_base::identity::definition::DefinitionId;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity},
};
use kagari_bytecode::{
    program::CompactTarget,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    exec_types::PublicItem,
    ids::FunctionRef,
};
use kagari_mir::verify::{MirVerificationErrorKind, VerifiedMirModule, verify_mir};
use kagari_sema::{
    compile_input::provider::{ProviderModule, project_provider_modules},
    db::SemanticDb,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::TypeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

fn i32_ty() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

fn main() {
    let cancel = CancellationToken::default();
    let layouts = ModuleIdentity::new("example", ["layouts"]).unwrap();
    let storage = ModuleIdentity::new("demo", ["storage"]).unwrap();
    let packages = PackageEnvironment::new(
        [
            (
                layouts.package().clone(),
                PackageScope {
                    dependency_aliases: [("demo".into(), storage.package().clone())].into(),
                    ..Default::default()
                },
            ),
            (storage.package().clone(), PackageScope::default()),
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
    let mut analysis = SemanticDb::default();
    let signatures = analysis.snapshot(sources.clone(), &cancel).unwrap();
    let [provider]: [_; 1] = project_provider_modules(&signatures, [storage_file], &cancel)
        .unwrap()
        .try_into()
        .unwrap();
    let samples = DefinitionId::root(storage.clone())
        .unwrap()
        .child(DefinitionKind::NativeType, "Samples", 0)
        .unwrap();
    let evidence = storage_contract(provider, samples.clone());
    let snapshot = analysis.snapshot(sources, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&storage, &evidence)],
        &cancel,
    )
    .unwrap();
    let mir_program = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let ir = mir_program
        .modules()
        .iter()
        .find(|module| &module.identity == mir_program.root())
        .unwrap();
    assert_eq!(ir.structures.len(), 3);
    inspect_layout(
        ir,
        "External",
        &[],
        &[(
            "storage",
            Ty::native_object(NominalTy {
                declaration: samples,
                arguments: vec![i32_ty()],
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
            ("number", i32_ty(), true),
            ("enabled", Ty::builtin(BuiltinType::Bool), false),
            ("samples", Ty::array(Box::new(i32_ty())), false),
        ],
    );
    inspect_layout(ir, "Deferred", &[i32_ty()], &[("payload", i32_ty(), false)]);
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        verify_mir(ir.clone().into_unverified(), &cancelled)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Cancelled,
    );
    let emitted = compact_emit::emit(&mir_program, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(emitted, &cancel).unwrap();
    let program = verified.program();
    let bytecode = &program.modules[program.root.index()];
    let mut tables = bytecode
        .vtables
        .iter()
        .filter(|table| !table.targets.is_empty());
    let plain = tables
        .clone()
        .find(|table| table.application.arguments.is_empty())
        .expect("boxed Number from Pair");
    let generic = tables
        .find(|table| table.application.arguments == [i32_ty()])
        .expect("boxed Number from Deferred<i32>");
    assert_ne!(plain.application.key, generic.application.key);
    for table in [plain, generic] {
        let declaration = table.application.key.authored().unwrap();
        assert_eq!(declaration.module(), &bytecode.identity);
        assert_eq!(
            declaration.segments().first().unwrap().kind,
            DefinitionKind::Impl
        );
        let interface = bytecode
            .contract
            .public_items
            .iter()
            .find_map(|item| match item {
                PublicItem::InterfaceTable(interface) if interface.key == table.application.key => {
                    Some(interface)
                }
                _ => None,
            })
            .expect("checked interface declaration");
        assert_eq!(interface.methods.len(), 1);
        let [CompactTarget::Function(function)] = table.targets.as_slice() else {
            panic!("one script implementation")
        };
        let function = verified.function(*function).unwrap();
        assert_eq!(function.identity.declaration.name(), Some("get"));
        assert_eq!(function.identity.arguments, table.application.arguments);
        println!("interface {} has one verified method slot", interface.name);
    }
    for (index, function) in program.functions.iter().enumerate() {
        assert_eq!(
            &program.modules[verified
                .owner_module(FunctionRef::new(index))
                .unwrap()
                .index()]
            .identity,
            function.identity.declaration.module()
        );
    }
    let main = program
        .functions
        .iter()
        .position(|function| function.identity.declaration.name() == Some("main"))
        .unwrap();
    let layout = verified
        .instructions(FunctionRef::new(main))
        .unwrap()
        .iter()
        .find_map(|op| {
            if let Operands::Construct { layout, .. } = op.operands
                && op.opcode == Opcode::MakeStruct
                && bytecode.structures[layout as usize].name() == Some("Pair")
            {
                Some(&bytecode.structures[layout as usize])
            } else {
                None
            }
        })
        .expect("Pair construction selects its exact layout");
    assert_eq!(
        layout
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["number", "enabled", "samples"]
    );
}

fn storage_contract(provider: ProviderModule, samples: DefinitionId) -> ExecutableModule {
    let definition = provider
        .types
        .into_iter()
        .find(|ty| ty.name == "Samples")
        .unwrap();
    assert_eq!(definition.kind, TypeKind::NativeStorage);
    assert!(definition.fields.is_empty() && definition.variants.is_empty());
    assert!(definition.bounds.is_empty());
    ExecutableModule {
        identity: provider.identity,
        native_declarations: Vec::new(),
        native_storage: vec![TypeDeclaration {
            declaration: samples,
            definition: TypeDef {
                name: definition.name,
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: definition.generic_params,
                bounds: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
            },
        }],
        host_schemas: Vec::new(),
        host_fields: Vec::new(),
    }
}

fn inspect_layout(
    ir: &VerifiedMirModule,
    name: &str,
    arguments: &[Ty],
    fields: &[(&str, Ty, bool)],
) {
    let layout = ir
        .structures
        .iter()
        .find(|layout| layout.name() == Some(name))
        .unwrap();
    let identity = &layout.declaration;
    assert_eq!(identity.module(), &ir.identity);
    assert_eq!(identity.depth(), 1);
    assert_eq!(identity.occurrence().unwrap(), 0);
    assert_eq!(layout.arguments, arguments);
    assert_eq!(layout.fields.len(), fields.len());
    println!("{}::{name}", identity.module());
    for (slot, (field, (name, ty, mutable))) in layout.fields.iter().zip(fields).enumerate() {
        let identity = &field.declaration;
        assert_eq!(identity.depth(), 2);
        assert_eq!(identity.occurrence().unwrap(), 0);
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
