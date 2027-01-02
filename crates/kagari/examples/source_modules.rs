//! Query source dependencies, then encode, load and execute their shared program.

use kagari_analyzer::AnalyzerQueries;
use kagari_types::ty::TyKind;

use kagari::engine::source::{SourceSession, export};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{artifact::CompactArtifact, program::contract::ExportTarget};
use kagari_runtime::compact::Runtime;
use kagari_stdlib::portable;

use kagari_source::source_database::SourceLayer;

fn main() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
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
        session.bind_module(&source, identity(name)).unwrap();
        session
            .set_source(&source, text.into(), SourceLayer::Base)
            .unwrap();
    }
    let snapshot = session
        .analyze(session.source_snapshot(), &CancellationToken::default())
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
    let checked = session
        .compile_snapshot(session.source_snapshot(), root.file, &Default::default())
        .unwrap();
    let encoded = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (decoded, attachment) = CompactArtifact::from_bytes(&encoded, &cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    let decoded_program = decoded.program();
    for (index, body) in decoded_program.functions.iter().enumerate() {
        println!("{:?} -> function @{index}", body.identity);
    }
    let root_bytecode = &decoded_program.modules[decoded_program.root.index()];
    let ExportTarget::Function(index) = root_bytecode
        .exports
        .iter()
        .find(|item| item.name == "make")
        .unwrap()
        .target
    else {
        panic!("public make signature")
    };
    let make = &decoded_program.functions[index.index()];
    let TyKind::Struct(result) = make.signature.result.kind() else {
        panic!("nominal return type")
    };
    let result_owner = result.declaration.module();
    assert_eq!(result_owner, &identity("shared"));
    println!("public return type belongs to {}", result_owner);
    let module_count = decoded_program.modules.len();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(decoded, &cancel).unwrap().into_shared();
    let mut actor = program.runtime(Default::default());
    let read = |actor: &mut Runtime| {
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>()
    };
    assert_eq!(read(&mut actor), Some(42));
    assert_eq!(read(&mut program.runtime(Default::default())), Some(42));
    println!("{module_count} modules, result 42");
}

fn identity(name: &str) -> ModuleIdentity {
    ModuleIdentity::new("demo", [name]).unwrap()
}
