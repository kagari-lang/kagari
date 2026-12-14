use crate::tests::common::{bare_compilation, compilation};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
mod hash_interface;
mod proof_visibility;
mod static_lowering;
mod type_exports;
mod update_demands;
mod worklist;

use crate::tests::standard::{self, capture};
use crate::{
    bytecode::compact_emit,
    source::{
        lower::{MirLoweringError, instances::MirLoweringOptions},
        program::{SourceProgramError, lower_program_with_demands},
    },
    tests::common,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::CompactArtifact,
    program::{CompactProgram, Origin, SlotBank},
    verify::{VerifiedCompactProgram, VerifyError},
    word::{Opcode, Operands, encode},
};
use kagari_exec::{
    exec_types::{ConcreteFunctionIdentity, GeneratedEntry, PublicItem},
    ids::FunctionRef,
};
use kagari_mir::{
    instruction::{CallTarget, Constant, Instruction},
    program::{ProgramErrorKind, VerifiedMirProgram, verify_program},
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_sema::{
    db::{ProjectView, SemanticDb},
    program::{CheckedProgram, ProgramCheckError},
    resolver::resolved::ResolvedName,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    line_index::PositionEncoding,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};

fn insert(db: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    db.bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
        .unwrap();
    db.set(&path, text.into(), SourceLayer::Base).unwrap()
}

fn checked(db: &SourceDatabase, root: FileId) -> CheckedProgram {
    SemanticDb::default()
        .snapshot(capture(db.snapshot()), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap()
}

#[test]
fn source_products_ignore_prior_declaration_query_order() {
    let mut sources = SourceDatabase::default();
    let generic = insert(
        &mut sources,
        "generic",
        "pub fn pass<T>(value: T) -> T { value } pub struct Cell<T> { val value: T }",
    );
    insert(
        &mut sources,
        "facade",
        "pub use pkg::generic::pass; pub struct Token {} pub fn value() -> i32 { pass(7) }",
    );
    let root = insert(
        &mut sources,
        "root",
        "pub use pkg::facade as api; use pkg::generic::pass; pub type TokenCell = pkg::generic::Cell<api::Token>; pub type IntCell = pkg::generic::Cell<i32>; pub fn run() -> i32 { pass(api::value()) }",
    );
    let input = sources.snapshot();
    let products = [None, Some(root), Some(generic)].map(|seed| {
        let mut analysis = SemanticDb::default();
        if let Some(seed) = seed {
            analysis
                .snapshot(
                    SourceSnapshot::single_file(input.file(seed).unwrap().clone()),
                    &Default::default(),
                )
                .unwrap();
        }
        let snapshot = analysis
            .snapshot(input.clone(), &Default::default())
            .unwrap();
        let checked = snapshot.check_program(root, &Default::default()).unwrap();
        let identity = checked.root().lowered.source.module_identity();
        let exported = checked.exports().function(identity, "api::value").unwrap();
        assert_eq!(checked.source_function(exported).unwrap().1.name, "value");
        let mir =
            lower_program_with_demands(&bare_compilation(&checked), &Default::default(), None)
                .unwrap();
        artifact_bytes(&mir, &Default::default())
    });
    assert_eq!(products[0], products[1]);
    assert_eq!(products[0], products[2]);
}

#[test]
fn imported_inherent_constant_lowers_the_providers_typed_value() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "limits",
        include_str!("../../tests/fixtures/source_package/inherent-constant-provider.kgr"),
    );
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../tests/fixtures/source_package/inherent-constant-user.kgr"),
    );
    let program = checked(&sources, root);
    let module = common::lower_root(&program, &Default::default()).unwrap();
    let read = module.functions.iter().find(|f| f.name == "read").unwrap();
    assert!(read.blocks[0].instructions.iter().any(|i| matches!(
        i,
        Instruction::LoadConst {
            constant: Constant::I64(4_294_967_299),
            ..
        }
    )));
}

#[test]
fn public_generic_dependency_functions_specialize_through_source_aliases() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "generic",
        "pub struct Cell<T> { pub val value: T } pub fn identity<T>(value: T) -> T { value }",
    );
    insert(
        &mut db,
        "aliases",
        "pub type IntCell = pkg::generic::Cell<i32>;",
    );
    insert(
        &mut db,
        "facade",
        "pub use pkg::generic::identity as forward; pub use pkg::aliases::IntCell as SharedCell;",
    );
    let root = insert(
        &mut db,
        "root",
        r#"
        use pkg::facade::{forward, SharedCell};
        pub fn integer() -> i32 { forward(7) }
        pub fn boolean() -> bool { forward(true) }
        pub fn alias(value: SharedCell) -> SharedCell { forward(value) }
        pub fn target(value: pkg::generic::Cell<i32>) -> pkg::generic::Cell<i32> {
            forward(value)
        }
        "#,
    );
    let checked = checked(&db, root);
    let mir =
        lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let generic = mir
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["generic"]))
        .unwrap();
    let instances = generic
        .functions
        .iter()
        .filter(|function| !function.instance.arguments.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(instances.len(), 3);
    assert!(
        instances
            .iter()
            .all(|instance| { instance.instance.declaration == instances[0].instance.declaration })
    );
    for builtin in [BuiltinType::I32, BuiltinType::Bool] {
        assert!(
            instances
                .iter()
                .any(|instance| { instance.instance.arguments == [Ty::builtin(builtin)] })
        );
    }
    let nominal_instances = instances
        .iter()
        .filter_map(|instance| {
            let [argument] = instance.instance.arguments.as_slice() else {
                return None;
            };
            match argument.kind() {
                TyKind::Struct(nominal) => Some(nominal),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        nominal_instances.len(),
        1,
        "alias and target share an instance"
    );
    assert_eq!(
        nominal_instances[0].arguments,
        [Ty::builtin(BuiltinType::I32)]
    );
    let cancel = CancellationToken::default();
    let program = standard::engine(&cancel)
        .link(stripped(&mir, &cancel), &cancel)
        .unwrap();
    let integer = program.bind::<(), i32>("integer").unwrap();
    let boolean = program.bind::<(), bool>("boolean").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call_with_cancel(integer, (), &cancel).unwrap(), 7);
    assert!(actor.call_with_cancel(boolean, (), &cancel).unwrap());
}

#[test]
fn imported_generic_methods_have_distinct_program_instances_and_share_the_limit() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "api",
        include_str!("../../../../examples/imported-traits/api.kgr"),
    );
    insert(
        &mut db,
        "model",
        include_str!("../../../../examples/imported-traits/generic-model.kgr"),
    );
    let root = insert(
        &mut db,
        "root",
        include_str!("../../../../examples/imported-traits/generic-consumer.kgr"),
    );
    let checked = checked(&db, root);
    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let model = ir
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["model"]))
        .unwrap();
    let methods = model
        .functions
        .iter()
        .filter(|function| {
            function
                .instance
                .declaration
                .name()
                .is_some_and(|name| name == "get")
        })
        .collect::<Vec<_>>();
    assert_eq!(methods.len(), 2);
    assert!(methods.iter().any(|function| {
        function.instance.arguments == [Ty::builtin(BuiltinType::Bool)]
            && ir.function(&function.instance).is_some()
    }));
    assert!(methods.iter().any(|function| {
        function.instance.arguments == [Ty::builtin(BuiltinType::I32)]
            && ir.function(&function.instance).is_some()
    }));
    let mut forged = ir.clone().into_unverified();
    let contract = forged
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.functions)
        .flat_map(|function| &mut function.blocks)
        .flat_map(|block| &mut block.instructions)
        .find_map(|instruction| match instruction {
            Instruction::Call {
                callee: CallTarget::SourceFunction(contract),
                ..
            } if !contract.arguments.is_empty() => Some(contract),
            _ => None,
        })
        .unwrap();
    contract.arguments[0] = Ty::builtin(BuiltinType::F32);
    assert!(matches!(
        verify_program(forged, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::UnresolvedFunction(_)
    ));
    let instance_count = ir
        .modules()
        .iter()
        .map(|module| {
            module
                .functions
                .iter()
                .filter(|function| !function.instance.arguments.is_empty())
                .count()
                + module
                    .structures
                    .iter()
                    .filter(|layout| !layout.arguments.is_empty())
                    .count()
                + module
                    .enumerations
                    .iter()
                    .filter(|layout| !layout.arguments.is_empty())
                    .count()
        })
        .sum::<usize>();
    let limit = instance_count - 1;
    let error = lower_program_with_demands(
        &compilation(&checked),
        &MirLoweringOptions {
            max_generic_instances: limit,
            ..Default::default()
        },
        None,
    )
    .unwrap_err();
    assert!(matches!(
        error,
        SourceProgramError::Lowering { error: MirLoweringError::Diagnostic(diagnostic), .. }
            if matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded {
                resource: "generic instances",
                limit: actual,
            } if actual == limit)
    ));
}

#[test]
fn public_abi_distinguishes_same_named_imported_types_and_constraints() {
    let mut db = SourceDatabase::default();
    for name in ["left", "right"] {
        insert(&mut db, name, "pub struct Item { val value: i32 }");
    }
    let mut artifacts = Vec::new();
    for side in ["Left", "Right"] {
        let source = format!(
            "use pkg::left::Item as Left; use pkg::right::Item as Right; trait LeftMarker {{}} trait RightMarker {{}} pub struct Wrap {{ val value: {side} }} pub fn expose(value: {side}) -> {side} {{ value }} pub trait Api {{ fn accept<T: {side}Marker>(self, value: T) -> T; }}"
        );
        let root = insert(&mut db, "root", &source);
        let ir = lower_program_with_demands(
            &compilation(&checked(&db, root)),
            &Default::default(),
            None,
        )
        .unwrap();
        artifacts.push(stripped(&ir, &Default::default()));
    }
    let roots = artifacts
        .iter()
        .map(|artifact| {
            let program = artifact.program();
            &program.modules[program.root.index()]
        })
        .collect::<Vec<_>>();
    assert_eq!(roots[0].identity, roots[1].identity);
    assert_eq!(roots[0].dependencies, roots[1].dependencies);
    for name in ["Wrap", "expose", "Api"] {
        let a = roots[0]
            .contract
            .public_items
            .iter()
            .find(|item| item.name() == name)
            .unwrap();
        let b = roots[1]
            .contract
            .public_items
            .iter()
            .find(|item| item.name() == name)
            .unwrap();
        assert_ne!(a, b, "{name}");
    }
    let PublicItem::Trait(interface) = roots[0]
        .contract
        .public_items
        .iter()
        .find(|item| item.name() == "Api")
        .unwrap()
    else {
        panic!("trait")
    };
    let bound = &interface.methods[0].signature.bounds[0].constraints[0];
    let declaration = &bound.declaration;
    assert!(declaration.module().path_eq(&["root"]));
    assert_eq!(declaration.name().unwrap(), "LeftMarker");
}

#[test]
fn public_generic_abi_ignores_binder_spelling_and_constraint_source_order() {
    let mut db = SourceDatabase::default();
    let mut items = Vec::new();
    for source in [
        "use std::hash::Hash; pub struct Box<T> { val value: T } pub trait Factory { fn id<T: Eq + Hash + PartialEq>(self, value: T) -> T; }",
        "use std::hash::Hash; pub struct Box<U> { val value: U } pub trait Factory { fn id<U>(self, value: U) -> U where U: PartialEq + Eq + Hash; }",
    ] {
        let root = insert(&mut db, "generic", source);
        let ir = lower_program_with_demands(
            &compilation(&checked(&db, root)),
            &Default::default(),
            None,
        )
        .unwrap();
        let verified = stripped(&ir, &Default::default());
        let program = verified.program();
        items.push(
            program.modules[program.root.index()]
                .contract
                .public_items
                .clone(),
        );
    }
    assert_eq!(items[0], items[1]);
}

fn fixture() -> CheckedProgram {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "shared",
        "fn id<T>(x: T) -> T { x } pub fn answer(x: i32) -> i32 { id(x) } pub fn flag(x: bool) -> i32 { if x { 1 } else { 0 } } pub struct Data { pub var x: i32 }",
    );
    insert(
        &mut db,
        "left",
        "pub use pkg::shared::answer; pub use pkg::shared::Data;",
    );
    insert(
        &mut db,
        "right",
        "pub use pkg::shared::answer; pub use pkg::shared::Data;",
    );
    db.set(
        "mem://unrelated",
        "fn broken() -> i32 { false }".into(),
        SourceLayer::Base,
    )
    .unwrap();
    let root = insert(
        &mut db,
        "root",
        "use pkg::left::answer as a; use pkg::right::answer as b; use pkg::left::Data; fn answer() -> bool { true } fn main() -> i32 { val p = Data { x: a(20) }; p.x += b(22); p.x }",
    );
    checked(&db, root)
}

#[test]
fn generic_layouts_keep_arguments_across_facades_and_share_program_limits() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "types",
        "pub struct Cell<T> { pub var value: T } pub enum Packet<T> { Data(T) } fn seed() { val c = Cell { value: true }; }",
    );
    insert(
        &mut db,
        "facade",
        "pub use pkg::types::Cell; pub use pkg::types::Packet;",
    );
    let root = insert(
        &mut db,
        "root",
        "use pkg::facade::Cell; use pkg::facade::Packet; fn main() -> Packet<i32> { val a = Cell { value: 7 }; val b = Cell { value: true }; Packet::Data(a.value) }",
    );
    let checked = SemanticDb::default()
        .snapshot(db.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    // The owner emits Packet<T> and Cell<bool>; the root emits Packet<i32>,
    // Cell<i32>, and its own Cell<bool>. The program budget counts all five.
    let options = MirLoweringOptions {
        max_generic_instances: 5,
        ..Default::default()
    };
    let ir = lower_program_with_demands(&compilation(&checked), &options, None).unwrap();
    let layouts = &ir
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap()
        .structures;
    assert_eq!(layouts.len(), 2);
    assert_eq!(layouts[0].declaration, layouts[1].declaration);
    assert_ne!(layouts[0].arguments, layouts[1].arguments);
    assert_ne!(layouts[0].fields[0].ty, layouts[1].fields[0].ty);
    let cancel = CancellationToken::default();
    let verified = stripped(&ir, &cancel);
    let mut program = verified.program().clone();
    let owner = program
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["types"]))
        .unwrap();
    let PublicItem::Type(template) = owner
        .contract
        .public_items
        .iter_mut()
        .find(|item| item.name() == "Packet")
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(template.generic_params.len(), 1);
    assert!(
        !owner
            .enumerations
            .iter()
            .any(|layout| layout.declaration.name() == Some("Packet"))
    );
    // Only the importer has a concrete Packet<i32> body layout.
    template.variants[0].payload[0] = Ty::builtin(BuiltinType::Bool);
    assert!(matches!(
        VerifiedCompactProgram::new(program, &cancel),
        Err(VerifyError::InvalidProduct("foreign layout ABI"))
    ));
    let limit = options.max_generic_instances - 1;
    let error = lower_program_with_demands(
        &compilation(&checked),
        &MirLoweringOptions {
            max_generic_instances: limit,
            ..options
        },
        None,
    )
    .unwrap_err();
    assert!(
        matches!(error, SourceProgramError::Lowering { error: MirLoweringError::Diagnostic(d), .. } if matches!(d.kind, DiagnosticKind::CompileLimitExceeded { resource: "generic instances", limit: actual } if actual == limit))
    );
}

#[test]
fn source_program_keeps_module_identity_and_resolves_transitive_call_contracts() {
    let checked = fixture();
    assert_eq!(
        checked
            .modules()
            .iter()
            .filter(|module| module.lowered.source.module_identity().package().as_str() == "pkg")
            .map(|module| module.lowered.source.module_identity().segment(0).unwrap())
            .collect::<Vec<_>>(),
        ["left", "right", "root", "shared"]
    );
    let program =
        lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let root = program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap();
    let calls = root
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions)
        .filter_map(|i| {
            if let Instruction::Call {
                callee: CallTarget::SourceFunction(contract),
                ..
            } = i
            {
                Some(contract)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert!(call.declaration.module().path_eq(&["shared"]));
        let binding = program
            .function(&ConcreteFunctionIdentity {
                generated: None,
                declaration: call.declaration.clone(),
                arguments: call.arguments.clone(),
            })
            .unwrap();
        let target = &program.modules()[binding.module].functions[binding.function.index()];
        assert_eq!(target.name, "answer");
        assert_eq!(target.instance.declaration, call.declaration);
    }
    assert!(
        program
            .modules()
            .iter()
            .find(|module| module.identity.path_eq(&["shared"]))
            .unwrap()
            .functions
            .iter()
            .any(|f| !f.instance.arguments.is_empty())
    );
    let cancel = CancellationToken::default();
    let program = standard::engine(&cancel)
        .link(stripped(&program, &cancel), &cancel)
        .unwrap();
    let result = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<i32>(), Some(42));
}

#[test]
fn missing_dependencies_and_mismatched_link_signatures_are_rejected() {
    let program =
        lower_program_with_demands(&compilation(&fixture()), &Default::default(), None).unwrap();
    let root = program.root().clone();
    let raw = program.into_unverified();
    let mut schema = raw.clone();
    let [field] = schema
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["shared"]))
        .unwrap()
        .structures
        .iter_mut()
        .find(|layout| {
            layout.declaration.module().path_eq(&["shared"])
                && layout.declaration.name() == Some("Data")
        })
        .unwrap()
        .fields
        .as_mut_slice()
    else {
        panic!("shared::Data must have one field")
    };
    assert!(field.mutable);
    field.mutable = false;
    assert!(matches!(
        verify_program(schema, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::Verification(MirVerificationError {
            kind: MirVerificationErrorKind::InvalidStructLayout,
            ..
        })
    ));
    let mut unresolved = raw.clone();
    for instruction in unresolved
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap()
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::Call {
            callee: CallTarget::SourceFunction(contract),
            ..
        } = instruction
        {
            common::edit_definition(&mut contract.declaration, |_, segments| {
                segments.last_mut().unwrap().name = "absent";
            });
        }
    }
    let error = verify_program(unresolved, &Default::default()).unwrap_err();
    assert_eq!(*error.module, root);
    assert!(
        matches!(
            error.kind,
            ProgramErrorKind::Verification(MirVerificationError {
                kind: MirVerificationErrorKind::InvalidInstance,
                ..
            })
        ),
        "{error:?}"
    );
    let mut missing = raw.clone();
    missing.modules.remove(0);
    assert!(matches!(
        verify_program(missing, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::InvalidGraph
    ));
    let mut cycle = raw.clone();
    cycle
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["shared"]))
        .unwrap()
        .dependencies
        .push(root.clone());
    assert!(verify_program(cycle, &Default::default()).is_ok());
    let mut wrong = raw.clone();
    let other = &wrong
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["shared"]))
        .unwrap()
        .functions
        .iter()
        .find(|f| f.name == "flag")
        .unwrap()
        .instance
        .declaration
        .clone();
    for instruction in wrong
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap()
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.blocks)
        .flat_map(|b| &mut b.instructions)
    {
        if let Instruction::Call {
            callee: CallTarget::SourceFunction(contract),
            ..
        } = instruction
        {
            contract.declaration = other.clone();
        }
    }
    assert!(
        matches!(verify_program(wrong, &Default::default()).unwrap_err().kind, ProgramErrorKind::FunctionContract(path) if path == other.clone())
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        verify_program(raw, &cancel).unwrap_err().kind,
        ProgramErrorKind::Cancelled
    ));
}

#[test]
fn program_limits_are_shared_across_modules() {
    let checked = fixture();
    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let count = ir
        .modules()
        .iter()
        .flat_map(|m| &m.functions)
        .flat_map(|f| &f.blocks)
        .map(|b| b.instructions.len() + usize::from(b.terminator.is_some()))
        .sum::<usize>();
    let error = lower_program_with_demands(
        &compilation(&checked),
        &MirLoweringOptions {
            max_instructions: count - 1,
            ..Default::default()
        },
        None,
    )
    .unwrap_err();
    assert!(
        matches!(error, SourceProgramError::Lowering { error: MirLoweringError::Diagnostic(d), .. } if matches!(d.kind, DiagnosticKind::CompileLimitExceeded {resource: "generated instructions", ..}))
    );
}

#[test]
fn dependency_diagnostics_and_function_targets_belong_to_the_checked_snapshot() {
    let mut db = SourceDatabase::default();
    let dependency = insert(
        &mut db,
        "dependency",
        "fn before() {} pub fn value() -> i32 { 1 }",
    );
    let root = insert(
        &mut db,
        "root",
        "use pkg::dependency::value; fn main() -> i32 { value() }",
    );
    let mut analysis = SemanticDb::default();
    let old = analysis
        .snapshot(capture(db.snapshot()), &Default::default())
        .unwrap();
    let resolved = |snapshot: &ProjectView| {
        let facts = snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts();
        facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, _)| {
                let name = facts.names.expr_resolution(id)?;
                let imported = facts.imported_functions.get(&name)?;
                Some((name, imported.id, imported.site.source_location().unwrap()))
            })
            .unwrap()
    };
    let (name, target, origin) = resolved(&old);
    assert!(matches!(&name, ResolvedName::Definition(id) if id.name() == Some("value")));
    let old_program = old.check_program(root, &Default::default()).unwrap();
    assert!(old_program.source_function(&target).is_some());
    db.set(
        "mem://dependency",
        "fn before() { fn inserted(x: i32) -> i32 { x } } pub fn value() -> i32 { 1 }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();
    let newer = analysis
        .snapshot(capture(db.snapshot()), &Default::default())
        .unwrap();
    let (new_name, new_target, new_origin) = resolved(&newer);
    assert_eq!(name, new_name);
    assert_ne!(target.function(), new_target.function());
    let retained = old.module(dependency).unwrap().source();
    let updated = newer.module(dependency).unwrap().source();
    for (source, site) in [(retained, origin), (updated, new_origin)] {
        assert_eq!(site.file, dependency);
        assert_eq!(site.revision, source.revision());
        assert_eq!(&source.text()[site.range.start..site.range.end], "value");
    }
    let newer_program = newer.check_program(root, &Default::default()).unwrap();
    assert!(newer_program.source_function(&target).is_none());
    assert!(newer_program.source_function(&new_target).is_some());
    assert!(old_program.source_function(&target).is_some());
    let old_input = compilation(&old_program);
    let newer_input = compilation(&newer_program);
    let supplier = old_input.source_module(target.unit).unwrap();
    let identity = supplier.source().module_identity();
    assert!(newer_input.module(identity).is_some());
    assert!(newer_input.source_module(target.unit).is_none());
    assert!(newer_input.source_module(new_target.unit).is_some());
    lower_program_with_demands(&newer_input, &Default::default(), None).unwrap();
    db.set(
        "mem://dependency",
        "pub fn value() -> i32 { 2 } fn broken() -> i32 { false }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();
    let current = analysis
        .snapshot(capture(db.snapshot()), &Default::default())
        .unwrap();
    assert!(
        current
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let ProgramCheckError::Diagnostics(records) = current
        .check_program(root, &Default::default())
        .unwrap_err()
    else {
        panic!("expected dependency error")
    };
    assert!(records.iter().all(|record| record.file == dependency
        && record.revision == current.module(dependency).unwrap().source().revision()));
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        current.check_program(root, &cancel),
        Err(ProgramCheckError::Cancelled)
    ));
}

#[test]
fn portable_default_method_origins_remain_with_the_definition_module() {
    let mut db = SourceDatabase::default();
    let model = "pub trait Read { fn read(self) -> i32;\n fn again(self) -> i32 { self.read() }\n}";
    insert(&mut db, "model", model);
    let root = insert(
        &mut db,
        "root",
        "use pkg::model::Read; struct Holder { val value: i32 } impl Read for Holder { fn read(self) -> i32 { self.value } } fn main() -> i32 { val x: Read = Holder { value: 7 }; x.again() }",
    );
    let checked = checked(&db, root);

    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let root_module = ir
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap();
    let inherited = root_module
        .functions
        .iter()
        .find(|function| function.instance.declaration.name().unwrap() == "again")
        .unwrap();
    assert!(inherited.instance.declaration.module().path_eq(&["root"]));
    assert!(
        inherited
            .debug
            .source_module
            .as_ref()
            .unwrap()
            .path_eq(&["model"])
    );
    assert_eq!(inherited.debug.source.as_ref().unwrap().uri, "mem://model");
    drop(checked);
    drop(db);
    let cancel = CancellationToken::default();
    let artifact = stripped(&ir, &cancel);
    let executable = artifact.program();
    let debug = &executable
        .functions
        .iter()
        .find(|body| body.identity == inherited.instance)
        .unwrap()
        .debug;
    let manifest = executable.source_manifest.as_ref().unwrap();
    let source = SourceFile::new("mem://model", model);
    let mut invocation = false;
    for entry in &debug.origins {
        let Origin::Source { file, span } = &entry.origin else {
            panic!("authored default body should retain its source range");
        };
        let document = &manifest.documents[*file as usize];
        assert!(
            document
                .modules
                .iter()
                .any(|module| module.path_eq(&["model"]))
        );
        assert_eq!(document.uri, "mem://model");
        assert!(
            source
                .position(span.start as usize, PositionEncoding::Utf8)
                .is_some()
        );
        invocation |= &model[span.start as usize..span.end as usize] == "self.read()";
    }
    assert!(
        invocation,
        "the inherited call must keep its authored byte range"
    );
}

#[test]
fn portable_inline_module_origins_keep_physical_offsets() {
    let text = "// 中文😀\r\nmod child {\r\n pub fn value() -> i32 { 42 }\r\n}\r\nuse self::child::value; fn main() -> i32 { value() }";
    let mut db = SourceDatabase::default();
    let root = insert(&mut db, "root", text);
    let checked = checked(&db, root);
    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let child = ir
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["root", "child"]))
        .unwrap();
    let function = &child.functions[0];
    let origin = function.debug.source.as_ref().unwrap();
    assert_eq!(origin.uri, "mem://root");
    assert!(
        function
            .debug
            .source_module
            .as_ref()
            .unwrap()
            .path_eq(&["root", "child"])
    );
    let source = SourceFile::new("mem://root", text);
    for span in function.source_spans() {
        let expected = source.position(span.start, PositionEncoding::Utf8).unwrap();
        let actual = origin.position(span.start).unwrap();
        assert_eq!(
            (actual.line, actual.column),
            (
                Some(expected.line as u32 + 1),
                Some(expected.character as u32 + 1)
            )
        );
    }
    let value = text.find("42").unwrap();
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| &block.instruction_spans)
            .any(|span| span.start == value)
    );
    drop(checked);
    drop(db);
    let artifact = stripped(&ir, &Default::default());
    let executable = artifact.program();
    let child = executable
        .functions
        .iter()
        .find(|body| body.identity == function.instance)
        .unwrap();
    let manifest = executable.source_manifest.as_ref().unwrap();
    let span = child
        .debug
        .origins
        .iter()
        .find_map(|entry| match &entry.origin {
            Origin::Source { file, span } if span.start as usize == value => {
                let document = &manifest.documents[*file as usize];
                assert_eq!(document.uri, "mem://root");
                assert!(
                    document
                        .modules
                        .iter()
                        .any(|module| module.path_eq(&["root", "child"]))
                );
                Some(span)
            }
            _ => None,
        })
        .expect("the Compact literal must retain the physical offset");
    assert_eq!(&text[span.start as usize..span.end as usize], "42");
    assert_eq!(
        source
            .position(span.start as usize, PositionEncoding::Utf8)
            .unwrap()
            .line,
        2
    );
}

fn compact(program: &VerifiedMirProgram, cancel: &CancellationToken) -> CompactProgram {
    compact_emit::emit(program, cancel).unwrap()
}

fn artifact_bytes(program: &VerifiedMirProgram, cancel: &CancellationToken) -> Vec<u8> {
    let product = VerifiedCompactProgram::new(compact(program, cancel), cancel).unwrap();
    CompactArtifact::from_verified(product, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

fn stripped(program: &VerifiedMirProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let bytes = artifact_bytes(program, cancel);
    let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    product
}

#[test]
fn local_function_values_in_imported_default_methods_keep_source_ownership() {
    let cancel = CancellationToken::default();
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "api",
        include_str!("../../tests/fixtures/source_package/imported-default-local-provider.kgr"),
    );
    let root = insert(
        &mut db,
        "root",
        include_str!("../../tests/fixtures/source_package/imported-default-local-user.kgr"),
    );
    let checked = checked(&db, root);

    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let code =
        VerifiedCompactProgram::new(compact_emit::emit(&ir, &cancel).unwrap(), &cancel).unwrap();
    let bytes = CompactArtifact::from_verified(code, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert_eq!(artifact.to_bytes(&cancel).unwrap(), bytes);
    let (verified, source) = artifact.into_parts();
    assert!(source.is_none());
    let restored = verified.program();

    let receiving = &restored.modules[restored.root.index()];
    let [origin] = receiving.contract.function_origins.as_slice() else {
        panic!("expected one relocated application");
    };
    let identity = &origin.placement;
    assert_eq!(identity.module(), &receiving.identity);
    assert!(identity.declaration.is_root());
    assert!(identity.enclosing().is_none());
    assert_eq!(
        identity.arguments,
        [
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool)
        ]
    );
    assert!(
        matches!(identity.generated.as_deref(), Some(GeneratedEntry::RelocatedLocal { authored }) if authored == &origin.authored)
    );
    assert!(origin.authored.module().path_eq(&["api"]));
    assert_eq!(origin.authored.name(), Some("identity"));
    assert!(
        !receiving
            .contract
            .named_declarations
            .iter()
            .any(|record| record.declaration == origin.authored)
    );

    let (local_index, local) = restored
        .functions
        .iter()
        .enumerate()
        .find(|(_, function)| &function.identity == identity)
        .unwrap();
    let manifest = restored.source_manifest.as_ref().unwrap();
    let Origin::Source { file, .. } = &local.debug.origins[0].origin else {
        panic!("relocated local must retain its authored origin");
    };
    assert_eq!(manifest.documents[*file as usize].uri, "mem://api");
    let (recursive, _) = restored
        .functions
        .iter()
        .enumerate()
        .find(|(_, function)| function.identity.enclosing() == Some(identity))
        .unwrap();
    let instructions = verified.instructions(FunctionRef::new(recursive)).unwrap();
    assert!(instructions.iter().any(|instruction| {
        matches!(instruction.operands, Operands::MakeClosure { target, .. }
            if target as usize == local_index)
    }));
    assert!(restored.update_evidence.bodies.iter().any(|body| {
        body.requirement.origin.enclosing() == Some(identity) && body.captures.is_empty()
    }));
    assert!(restored.update_evidence.targets.iter().any(|target| {
        target.body == *identity
            && target.application.generated.is_none()
            && target.application.declaration == origin.authored
            && target.application.arguments == identity.arguments
    }));
    assert!(restored.update_evidence.sources.iter().any(|source| {
        source.declaration == origin.authored && source.bodies.contains(identity)
    }));

    let main = restored.exports.entry.as_ref().unwrap();
    let main = restored
        .functions
        .iter()
        .position(|body| &body.identity.declaration == main)
        .unwrap();
    let boxing = verified
        .instructions(FunctionRef::new(main))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::MakeInterface)
        .unwrap();
    let Operands::MakeInterface {
        dst,
        receiver,
        bank: SlotBank::Scalar,
        table,
    } = boxing.operands
    else {
        panic!("i32 interface receiver must use the scalar bank");
    };
    let wrong_bank = encode(
        Opcode::MakeInterface,
        Operands::MakeInterface {
            dst,
            receiver,
            bank: SlotBank::Ref,
            table,
        },
    )
    .unwrap();
    let mut forged = restored.clone();
    forged.functions[main].words[boxing.start_pc..boxing.next_pc]
        .copy_from_slice(wrong_bank.as_words());
    assert_eq!(
        VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface receiver bank"),
    );

    // A reachable sibling with the same signature cannot stand in for this local.
    let wrong = restored
        .modules
        .iter()
        .flat_map(|module| &module.contract.named_declarations)
        .find(|record| {
            record.declaration.parent() == origin.authored.parent()
                && record.declaration.name() == Some("other")
        })
        .unwrap()
        .declaration
        .clone();
    let mut forged = restored.clone();
    forged.modules[restored.root.index()]
        .contract
        .function_origins[0]
        .authored = wrong.clone();
    assert!(matches!(
        VerifiedCompactProgram::new(forged, &cancel),
        Err(VerifyError::InvalidProduct("linked type proofs"))
    ));

    let mut forged = ir.into_unverified();
    forged
        .modules
        .iter_mut()
        .find(|module| module.identity == receiving.identity)
        .unwrap()
        .abi
        .function_origins[0]
        .authored = wrong;
    assert!(matches!(
        verify_program(forged, &Default::default())
            .unwrap_err()
            .kind,
        ProgramErrorKind::InvalidGraph
    ));

    drop((checked, db));
    let program = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let result = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<i32>(), Some(42));
}
