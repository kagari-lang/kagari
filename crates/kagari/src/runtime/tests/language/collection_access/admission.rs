use crate::runtime::tests::language::library_namespaces::standard_engine;
use kagari_bytecode::program::verify_program;
use kagari_exec::exec_types::PublicItem;
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty};

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn forged_access_upgrades_are_rejected_before_loading() {
    let engine =
        KagariEngine::with_native_modules(Default::default(), standard_library().modules().unwrap()).unwrap();
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new(
                "access-wire.kgr",
                r#"
pub fn inspect(values: std::collections::List<i32>) { values.len(); }
fn main() { val values = Vec::from([1, 2]); inspect(values); }
"#,
            ),
            Default::default(),
        )
        .unwrap();

    verify_program(
        &artifact.program,
        &Default::default(),
    )
    .unwrap();
    let root = artifact.program.root.index();
    let index = artifact.program.modules[root]
        .functions
        .iter()
        .position(|f| f.name == "inspect")
        .unwrap();
    let mut forged = artifact.program.clone();
    let function = &mut forged.modules[root].functions[index];
    if let Some(Ty::Trait(interface)) = function.metadata.semantic.params.get_mut(&0) {
        interface.declaration = mutable_list(&interface.declaration);
    }
    assert!(verify_program(&forged, &Default::default()).is_err());
    let mut forged = artifact.program.clone();
    forged.modules[root].functions[index]
        .metadata
        .semantic
        .params
        .clear();
    assert!(verify_program(&forged, &Default::default()).is_err());
    let mut forged = artifact;
    let table = forged.program.modules.iter_mut().flat_map(|module| &mut module.public_items).find_map(|item| match item {
        PublicItem::InterfaceTable(table) if matches!(&table.trait_type, Ty::Trait(interface) if interface.declaration.name() == Some("List")) => Some(table),
        _ => None,
    }).unwrap();
    if let Ty::Trait(interface) = &mut table.trait_type {
        interface.declaration = mutable_list(&interface.declaration);
    }
    assert!(
        forged
            .validate_for_loader(&Default::default(), &Default::default())
            .is_err()
    );
}
*/

#[test]
fn boxed_interface_dispatch_requires_an_interface_value_without_collection_markers() {
    let engine = standard_engine(Default::default());
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new(
                "ordinary-interface-receiver.kgr",
                r#"
trait Reader { fn read(self) -> i32; }
pub fn inspect(value: Reader) -> i32 { value.read() }
fn main() -> i32 { 42 }
"#,
            ),
            Default::default(),
        )
        .unwrap();

    verify_program(&artifact.program, &Default::default()).unwrap();
    let mut program = artifact.program.clone();
    let root = program.root.index();
    let function = program.modules[root]
        .functions
        .iter_mut()
        .find(|function| function.name == "inspect")
        .unwrap();
    let original = function.metadata.semantic.params[&0].clone();
    let replacement = Ty::tuple(vec![Ty::builtin(BuiltinType::I32)]);
    let semantic = &mut function.metadata.semantic;
    for ty in semantic
        .params
        .values_mut()
        .chain(semantic.slots.values_mut())
    {
        if *ty == original {
            *ty = replacement.clone();
        }
    }
    let declaration = program.modules[root]
        .public_items
        .iter_mut()
        .find_map(|item| match item {
            PublicItem::Function(function) if function.signature.name == "inspect" => {
                Some(function)
            }
            _ => None,
        })
        .unwrap();
    declaration.signature.params[0].ty = replacement;
    assert!(
        verify_program(&program, &Default::default()).is_err(),
        "a raw heap value cannot satisfy boxed-interface dispatch by sharing its physical representation"
    );
}

/* stdlib test support paused (NC01-NC06).
fn mutable_list(id: &DefinitionId) -> DefinitionId {
    let parent = id.parent().unwrap();
    let segment = id.segments().pop().unwrap();
    parent.child(segment.kind, "MutableList", segment.occurrence)
        .unwrap()
} */
