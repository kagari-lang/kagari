//! Query source dependencies, then encode, load and execute their shared program.

use kagari_analyzer::AnalyzerQueries;
use kagari_types::ty::TyKind;

use kagari_exec::exec_types::PublicItem;
use kagari_runtime::module::entry::ProgramEntry;

use kagari::{
    context::ExecutionContext,
    engine::{
        KagariEngine,
        source::{ArtifactOptions, NativeInputExport},
    },
    program::Program,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::artifact::KbcArtifact;

use kagari_source::source_database::SourceLayer;

fn main() {
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(None, &Default::default())
        .unwrap();
    let engine = builder.build().unwrap();
    for (name, text) in [
        (
            "shared",
            "pub struct Data { pub val number: i32 } pub fn value() -> i32 { 42 }",
        ),
        ("left", "use demo::shared;"),
        ("right", "use demo::shared;"),
        (
            "root",
            "use demo::left; use demo::right; use demo::shared::value; use demo::shared::Data; fn pass(x: Data) -> i32 { x.number } pub fn make() -> Data { Data { number: 42 } } fn main() -> i32 { value() }",
        ),
    ] {
        let source = format!("memory://{name}");
        engine.bind_module(&source, identity(name)).unwrap();
        engine
            .set_source(&source, text.into(), SourceLayer::Base)
            .unwrap();
    }
    let snapshot = engine
        .analyze(engine.source_snapshot(), &CancellationToken::default())
        .unwrap();
    let root_identity = identity("root");
    for module in snapshot
        .module_graph()
        .reachable_order(&root_identity, &CancellationToken::default())
        .unwrap()
    {
        println!("{module}");
    }
    let root = snapshot.module_graph().node(&root_identity).unwrap();
    let file = snapshot.module(root.file).unwrap();
    let offset = file.source().text().rfind("value()").unwrap();
    let function = snapshot
        .queries()
        .module(root.file, &Default::default())
        .unwrap()
        .unwrap()
        .source_function_at(offset)
        .unwrap();
    println!(
        "imported {} -> {}",
        function.signature.name,
        function.signature.return_type.display_name()
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let type_offset = file.source().text().find("Data)").unwrap();
    let declaration = snapshot
        .queries()
        .definition_at(root.file, type_offset, &Default::default())
        .unwrap()
        .unwrap();
    let location = declaration.source_location().expect("authored dependency");
    assert_ne!(location.file, root.file);
    let defining_text = snapshot.module(location.file).unwrap().source().text();
    assert_eq!(
        &defining_text[location.range.start..location.range.end],
        "Data"
    );
    println!(
        "imported type {} has a dependency-owned definition",
        declaration.name
    );
    let checked = engine
        .compile_snapshot(engine.source_snapshot(), root.file, &Default::default())
        .unwrap();
    let artifact = engine
        .emit_artifact(
            &checked,
            ArtifactOptions {
                native_input: NativeInputExport::BytecodeOnly,
                ..Default::default()
            },
        )
        .unwrap();
    let encoded = artifact.to_bytes().unwrap();
    let decoded = KbcArtifact::from_bytes(&encoded).unwrap();
    let decoded_program = &decoded.program;
    for (slot, module) in decoded_program.modules.iter().enumerate() {
        for function in &module.functions {
            println!(
                "{}::{} -> module {}, function {}",
                module.identity,
                function.name,
                slot,
                function.id.index()
            );
        }
    }
    let root_bytecode = &decoded_program.modules[decoded_program.root.index()];
    let PublicItem::Function(make) = root_bytecode
        .public_items
        .iter()
        .find(|item| item.name() == "make")
        .unwrap()
    else {
        panic!("public make signature")
    };
    let TyKind::Struct(result) = make.signature.return_type.kind() else {
        panic!("nominal return type")
    };
    let result_owner = result.declaration.module();
    assert_eq!(result_owner, &identity("shared"));
    println!("public return type belongs to {}", result_owner);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let program =
        Program::from_artifact(decoded, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let _selected_loaded = runtime.select_program(&loaded).unwrap();
    let report = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    assert_eq!(report.return_value.as_i32(), Some(42));
    let mut second = engine.runtime(ExecutionContext::default());
    assert!(
        second
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .is_err()
    );
    let second_loaded = second.load_program(&program, Default::default()).unwrap();
    assert_eq!(
        second
            .execute(&second_loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32(),
        Some(42)
    );
    println!(
        "{} modules, result {:?}",
        _selected_loaded.members().count(),
        report.return_value.as_i32()
    );
}

fn identity(name: &str) -> ModuleIdentity {
    ModuleIdentity::new("demo", [name]).unwrap()
}
