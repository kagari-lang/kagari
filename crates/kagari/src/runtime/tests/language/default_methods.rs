use crate::runtime::tests::language::library_namespaces::standard_session;
use crate::{BytecodeArtifact, context::ExecutionContext, program::Program};
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::{
    instruction::{BytecodeInstruction, CallTarget},
    program::{ModuleRef, verify_program},
};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    declarations::callable::CallableImplementation, exec_types::PublicItem,
};
use kagari_runtime::module::entry::ProgramEntry;
use kagari_source::{source::SourceFile, source_database::SourceLayer};
use kagari_stdlib::identity as library;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::slice;

mod bound_construction;
mod default_method_contracts;
mod shared_arithmetic;

// Temporarily paused: stdlib restoration (NC01-NC06).
// #[rstest]
// fn ordinary_default_methods(
//     #[files("**/*.kgr")]
//     #[base_dir = "tests/fixtures/language/default_methods"]
//     #[files("../../iterable-default-cursor.kgr")]
//     path: PathBuf,
// ) {
//     let source = fs::read_to_string(&path).unwrap_or_else(|error| {
//         panic!(
//             "failed to read default-method fixture {}: {error}",
//             path.display()
//         )
//     });
//     let mut config = EngineConfig::default();
//     config.default_runtime.gc.collection_threshold = Some(1);
//     let engine = execution::engine(config);
//     let artifact = engine
//         .compile_source(SourceFile::new("defaults.kgr", source))
//         .unwrap();
//     execution::assert_returns_i32(
//         &engine,
//         artifact,
//         &[
//             execution::Route::Source,
//             execution::Route::Artifact,
//             execution::Route::ArtifactJit,
//         ],
//         42,
//     );
// }

#[test]
fn imported_defaults_preserve_private_helpers_and_declaration_names() {
    let engine = standard_session(Default::default());
    let mut root = None;
    for (name, source) in [
        (
            "model",
            "pub trait Read<T> { fn read(self) -> T; fn again(self) -> T { helper(self.read()) } } fn helper<T>(x: T) -> T { x }",
        ),
        (
            "root",
            "use pkg::model::Read; struct Holder<T> { val value: T } impl<T> Read<T> for Holder<T> { fn read(self) -> T { self.value } } fn helper(x: i32) -> i32 { 0 } fn boxed<T>(x: Holder<T>) -> Read<T> { x } fn main() -> i32 { boxed(Holder { value: 42 }).again() }",
        ),
    ] {
        let path = format!("mem://{name}");
        engine
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let id = engine
            .set_source(&path, source.into(), SourceLayer::Base)
            .unwrap();
        if name == "root" {
            root = Some(id);
        }
    }
    let checked = engine
        .compile_snapshot(
            engine
                .prepare_session_snapshot(&Default::default())
                .unwrap(),
            root.unwrap(),
            &Default::default(),
        )
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let module = &artifact.program.modules[artifact.program.root.index()];
    let default = module
        .functions
        .iter()
        .find(|function| {
            function
                .identity
                .as_ref()
                .is_some_and(|identity| identity.declaration.name().unwrap() == "again")
        })
        .unwrap();
    let origin = default.metadata.debug.source_module.unwrap();
    assert!(
        artifact.program.modules[origin.index()]
            .identity
            .path_eq(&["model"])
    );
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(
            &Program::from_artifact(
                BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap(),
                &Default::default(),
                &Default::default(),
            )
            .unwrap(),
            Default::default(),
        )
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn invalid_default_bodies_are_checked_even_without_an_implementation() {
    let engine = standard_session(Default::default());
    for source in [
        "trait Bad { fn bad(self) -> i32 { missing } } fn main() {}",
        "trait Bad { fn bad(self) -> i32 { true } } fn main() {}",
        "trait Bad { fn required(self) -> i32; } struct Number {} impl Bad for Number {} fn main() {}",
        "trait Bad { fn bad(self) -> Self { 0 } } fn main() {}",
    ] {
        assert!(
            engine
                .compile_to_artifact(
                    SourceFile::new("invalid-default.kgr", source),
                    Default::default()
                )
                .is_err(),
            "accepted {source}"
        );
    }
}

#[test]
fn malformed_default_contracts_and_source_origins_are_rejected() {
    let artifact = standard_session(Default::default()).compile_to_artifact(SourceFile::new("defaults.kgr", "pub trait Read { fn read(self) -> i32 { 42 } } struct Number {} impl Read for Number {} fn main() -> i32 { Number {}.read() }"),  Default::default()).unwrap();
    let artifact = editable_artifact(artifact);
    for mutation in 0..5 {
        let mut program = artifact.program.clone();
        let module = &mut program.modules[program.root.index()];
        if mutation < 3 {
            let contract = module
                .public_items
                .iter_mut()
                .find_map(|item| {
                    let PublicItem::Trait(contract) = item else {
                        return None;
                    };
                    Some(contract)
                })
                .unwrap();
            if mutation == 0 {
                contract.methods.push(contract.methods[0].clone());
            } else if mutation == 1 {
                contract.methods[0].signature.name = "missing_implementation".into();
            } else {
                contract.methods[0].implementation =
                    CallableImplementation::Native(library::trait_id("List"));
            }
        } else if mutation == 3 {
            let implementation = module
                .public_items
                .iter_mut()
                .find_map(|item| {
                    if let PublicItem::InterfaceTable(table) = item {
                        Some(table)
                    } else {
                        None
                    }
                })
                .unwrap();
            implementation.methods.clear();
        } else {
            module.functions[0].metadata.debug.source_module = Some(ModuleRef::new(999));
        }
        assert!(
            BytecodeArtifact::from_program(program, Default::default(), &Default::default())
                .is_err()
        );
    }
}

#[test]
fn generic_default_helpers_are_materialized_in_their_declaring_module() {
    let engine = standard_session(Default::default());
    let mut root = None;
    for (name, source) in [
        (
            "model",
            r#"
use std::hash::Hash;
pub trait Read { fn read(self) -> i32; }
fn retain<T: Read>(value: T) -> fn() -> Read { || value }
fn erase_hash<T: Hash>(value: T) -> Hash { value }
pub trait Keep {
    fn keep<T: Read>(self, value: T) -> fn() -> Read { retain(value) }
    fn hashed<T: Hash>(self, value: T) -> Hash { erase_hash((value, 7)) }
}
"#,
        ),
        (
            "root",
            r#"
use pkg::model::{Keep, Read};
use std::hash::Hash;
struct Source {}
impl Keep for Source {}
struct Item { val value: i32 }
impl Read for Item { fn read(self) -> i32 { self.value } }
impl PartialEq for Item { fn eq(self, other: Self) -> bool { self.value == other.value } }
impl Eq for Item {}
impl Hash for Item { fn hash(self) -> i64 { 17i64 } }
fn main() -> i32 {
    val source = Source {};
    val item = Item { value: 42 };
    val get = source.keep(item);
    if source.hashed(item).hash() == (item, 7).hash() { get().read() } else { 0 }
}
"#,
        ),
    ] {
        let path = format!("mem://{name}");
        engine
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let revision = engine
            .set_source(&path, source.into(), SourceLayer::Base)
            .unwrap();
        if name == "root" {
            root = Some(revision);
        }
    }
    let checked = engine
        .compile_snapshot(
            engine
                .prepare_session_snapshot(&Default::default())
                .unwrap(),
            root.unwrap(),
            &Default::default(),
        )
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let decoded = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let program =
        Program::from_artifact(decoded, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn ordinary_interface_methods_require_receiver_bound_witnesses() {
    let artifact = standard_session(Default::default())
        .compile_to_artifact(
            SourceFile::new(
                "receiver-bound.kgr",
                include_str!("../../../../tests/fixtures/language/default_methods/shared_interface_tables_supply_receiver_bound_operations.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    let artifact = editable_artifact(artifact);
    for mutation in ["operation", "construction", "selection"] {
        let mut program = artifact.program.clone();
        let call = program.modules[program.root.index()]
            .functions
            .iter_mut()
            .flat_map(|function| &mut function.instructions)
            .find_map(|instruction| match instruction {
                BytecodeInstruction::Call {
                    callee: CallTarget::InterfaceMethod { contract, .. },
                    ..
                } if contract.interface.declaration.name() == Some("Reader") => Some(contract),
                _ => None,
            })
            .unwrap();
        assert!(call.arguments.is_empty() && call.receiver.is_none());
        assert!(!call.operations.is_empty());
        let marker = call
            .constructions
            .iter_mut()
            .find(|witness| witness.requirement.interface.declaration.name() == Some("Marker"))
            .expect("methodless bound still requires concrete construction evidence");
        assert!(matches!(
            marker.selection,
            ConstructionSelection::Declared { .. }
        ));
        match mutation {
            "operation" => call.operations.clear(),
            "construction" => call.constructions.retain(|witness| {
                witness.requirement.interface.declaration.name() != Some("Marker")
            }),
            "selection" => marker.selection = ConstructionSelection::Interface,
            _ => unreachable!(),
        }
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "forged bound {mutation}"
        );
    }
}

#[test]
fn concrete_nominal_layout_fields_are_verified_without_source() {
    let artifact = standard_session(Default::default())
        .compile_to_artifact(
            SourceFile::new(
                "concrete-layout.kgr",
                include_str!("../../../../tests/fixtures/language/default_methods/shared_generic_methods_construct_nominal_values.kgr"),
            ),
            Default::default(),
        )
        .unwrap();
    let artifact = editable_artifact(artifact);
    let mut program = artifact.program.clone();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let layout = program.modules[program.root.index()]
        .structures
        .iter_mut()
        .find(|layout| {
            layout.declaration.name() == Some("Box") && layout.arguments == slice::from_ref(&i32_ty)
        })
        .expect("concrete Box<i32> layout");
    assert_eq!(layout.fields[0].ty, i32_ty);
    layout.fields[0].ty = Ty::builtin(BuiltinType::String);
    assert!(verify_program(&program, &Default::default()).is_err());

    for forge_construction in [true, false] {
        let mut program = artifact.program.clone();
        let arguments = program.modules[program.root.index()]
            .functions
            .iter_mut()
            .flat_map(|function| &mut function.instructions)
            .find_map(|instruction| match instruction {
                BytecodeInstruction::MakeStruct { arguments, .. }
                    if forge_construction && arguments == slice::from_ref(&i32_ty) =>
                {
                    Some(arguments)
                }
                BytecodeInstruction::ReadAggregateField { field, .. }
                    if !forge_construction && field.arguments == slice::from_ref(&i32_ty) =>
                {
                    Some(&mut field.arguments)
                }
                _ => None,
            })
            .expect("closed Box<i32> construction or field access");
        if forge_construction {
            arguments.clear();
        } else {
            arguments[0] = Ty::builtin(BuiltinType::String);
        }
        assert!(
            verify_program(&program, &Default::default()).is_err(),
            "closed layout forgery (construction: {forge_construction})"
        );
    }
}

/// Verify the unmodified input before testing each forgery.
fn editable_artifact(artifact: BytecodeArtifact) -> BytecodeArtifact {
    verify_program(&artifact.program, &Default::default()).unwrap();
    artifact
}
