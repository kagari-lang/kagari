use super::{checked, insert, stripped};
use crate::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::CheckedCompilation,
        lower::instances::MirLoweringOptions,
        program::{lower_changes, lower_program},
        work_metrics,
    },
    tests::{
        common::{bare_compilation, compilation, source_free_compact},
        standard,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Directory, Function},
    program::contract::{BodyRole, ExportTarget},
};
use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::source_database::SourceDatabase;
use kagari_types::{
    language::binding::range_declaration,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

#[test]
fn removing_the_last_cross_module_call_keeps_the_installed_application_and_layout() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "provider",
        include_str!("../../../tests/fixtures/updates/retained-cross-module-provider.kgr"),
    );
    let root = insert(
        &mut sources,
        "root",
        "use pkg::provider; fn main() -> i32 { provider::kept(41) }",
    );
    let options = MirLoweringOptions::default();
    let cancel = &options.cancel;
    let mut db = SemanticDb::default();
    let old = db
        .snapshot(sources.snapshot(), cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let input = bare_compilation(&old);
    let baseline = input.baseline(cancel).unwrap();
    let original = lower_program(&input, &options).unwrap();
    let provider = original
        .modules()
        .iter()
        .find(|m| m.identity.path_eq(&["provider"]))
        .unwrap();
    let kept = &provider
        .functions
        .iter()
        .find(|f| f.instance.declaration.name() == Some("kept"))
        .unwrap()
        .instance;
    assert_eq!(kept.arguments, [Ty::builtin(BuiltinType::I32)]);
    let slot = &provider
        .structures
        .iter()
        .find(|s| s.declaration.name() == Some("Slot"))
        .unwrap()
        .declaration;
    let installed = standard::engine(cancel)
        .link(stripped(&original, cancel), cancel)
        .unwrap()
        .into_shared();
    let mut actor = installed.runtime(Default::default());
    assert_eq!(
        actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
        Some(41)
    );
    let base = installed.patch_base();
    let directory = base.directory().unwrap();
    let layout = directory.types(slot).next().unwrap();
    let signature = directory.signature(kept).unwrap().clone();
    insert(
        &mut sources,
        "root",
        "use pkg::provider; fn main() -> i32 { 2 }",
    );
    let (edited, changes) = db
        .snapshot(sources.snapshot(), cancel)
        .unwrap()
        .check_update(root, &old, cancel)
        .unwrap();
    let next = CheckedCompilation::for_changes(&edited, &baseline, &changes, cancel).unwrap();
    work_metrics::reset();
    let sparse = lower_changes(&next, &options, directory, &changes).unwrap();
    assert_eq!(work_metrics::snapshot().bodies, 1);
    let patch = emit_patch(&sparse, directory, options.optimization.level, cancel)
        .unwrap()
        .patch;
    assert!(
        matches!(patch.functions.as_slice(), [Function::Replace(body)] if body.identity.declaration.name() == Some("main"))
    );
    assert!(
        patch
            .modules
            .iter()
            .all(|part| part.module.layouts.is_empty())
    );
    let bytes = patch.encode(directory.predecessor(), cancel).unwrap();
    let update = base
        .prepare_bytes(&bytes, &[input.root().clone()].into(), cancel)
        .unwrap();
    installed.publish(update).unwrap();
    assert_eq!(
        actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
        Some(2)
    );
    let base = installed.patch_base();
    let directory = base.directory().unwrap();
    assert!(directory.has_layout(&layout));
    assert_eq!(directory.signature(kept), Some(&signature));
    for (source, removed) in [
        (
            "struct Slot<T> { val value:T } pub fn other() -> i32 {0}",
            "kept",
        ),
        ("pub fn kept<T>(value: T) -> T { value }", "Slot"),
    ] {
        insert(&mut sources, "provider", source);
        let result = db
            .snapshot(sources.snapshot(), cancel)
            .unwrap()
            .check_update(root, &edited, cancel);
        assert!(
            matches!(result,Err(ProgramCheckError::Update(message)) if message.contains("removed installed source declaration") && message.contains(removed))
        );
    }
    assert_eq!(
        actor.run_entry_with_cancel(cancel).unwrap().scalar::<i32>(),
        Some(2)
    );
}

#[test]
fn range_edits_reuse_installed_layouts_and_export_new_core_applications() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/updates/range-live.kgr"),
    );
    let options = MirLoweringOptions::default();
    let cancel = &options.cancel;
    let mut db = SemanticDb::default();
    let old = db
        .snapshot(standard::capture(sources.snapshot()), cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let input = compilation(&old);
    let baseline = input.baseline(cancel).unwrap();
    let live = lower_program(&input, &options).unwrap();
    let loaded = source_free_compact(&live, cancel);
    let directory = Directory::new(&loaded, cancel).unwrap().unwrap();
    let application = |kind, arguments| {
        Ty::value_struct(NominalTy {
            declaration: range_declaration(kind),
            arguments,
            associated_types: Default::default(),
        })
    };
    let flags = application(RangeKind::Exclusive, vec![Ty::builtin(BuiltinType::Bool)]);
    let all = application(RangeKind::Full, vec![]);
    let string = Ty::builtin(BuiltinType::String);
    let text = application(RangeKind::Exclusive, vec![string.clone()]);
    let prefix = application(RangeKind::To, vec![string.clone()]);
    let graph = loaded.program();
    let caller = &graph.modules[graph.root.index()];
    assert!(caller.structures.contains(&flags));
    assert!(caller.structures.contains(&all));
    assert!(directory.exports_type(input.root(), "All", &[]));
    assert!(directory.has_layout(&flags));
    assert!(!directory.has_layout(&text));
    assert!(!directory.has_layout(&prefix));

    insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/updates/range-candidate.kgr"),
    );
    let (edited, changes) = db
        .snapshot(standard::capture(sources.snapshot()), cancel)
        .unwrap()
        .check_update(root, &old, cancel)
        .unwrap();
    let next = CheckedCompilation::for_changes(&edited, &baseline, &changes, cancel).unwrap();
    let sparse = lower_changes(&next, &options, &directory, &changes).unwrap();
    let patch = emit_patch(&sparse, &directory, options.optimization.level, cancel)
        .unwrap()
        .patch;
    let part = |owner| {
        &patch
            .modules
            .iter()
            .find(|part| &part.module.identity == owner)
            .unwrap()
            .module
    };
    let caller = part(input.root());
    assert!(caller.structures.contains(&flags));
    assert!(caller.structures.contains(&text));
    let declaration = range_declaration(RangeKind::Exclusive);
    let core = part(declaration.module());
    assert!(!core.layouts.iter().any(|layout| layout.ty() == flags));
    for (name, ty, args) in [("Interval", text, vec![string]), ("Prefix", prefix, vec![])] {
        assert!(core.layouts.iter().any(|layout| layout.ty() == ty));
        assert!(caller.exports.iter().any(|item| item.name == name
            && matches!(&item.target, ExportTarget::Type { ty: actual, inputs } if actual == &ty && inputs == &args)));
    }
}

#[test]
fn large_frames_keep_static_recipes_and_execute_after_stripped_roundtrip() {
    // A frame can exceed both the opaque-byte and operand-list bounds while
    // every individual instruction stays small. Exercise the preserved recipe
    // and a replaceable body through the same source-free installation.
    let source = format!(
        "static val SEED: i32 = {{ {} 42 }};
         fn run(n: i32) -> i32 {{ var s = n; {} s }}
         pub fn result() -> i32 {{ run(SEED) }}",
        "1 + 2;".repeat(700),
        "s = s + 1;".repeat(700),
    );
    let mut sources = SourceDatabase::default();
    let root = insert(&mut sources, "root", &source);
    let program = lower_program(
        &compilation(&checked(&sources, root)),
        &MirLoweringOptions::default(),
    )
    .unwrap();
    let cancel = CancellationToken::default();
    let installed = standard::engine(&cancel)
        .link(stripped(&program, &cancel), &cancel)
        .unwrap();
    let result = installed.bind::<(), i32>("result").unwrap();
    let mut actor = installed.runtime(Default::default());
    assert_eq!(actor.call_with_cancel(result, (), &cancel).unwrap(), 742);
}

#[test]
fn publication_keeps_preoptimization_tokens_and_executable_recipe() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/updates/publication.kgr"),
    );
    let source = checked(&sources, root);
    let program = lower_program(
        &compilation(&source),
        &MirLoweringOptions {
            optimization: Default::default(),
            ..Default::default()
        },
    )
    .unwrap();
    let body = program
        .update_evidence()
        .bodies
        .iter()
        .find(|body| {
            body.requirement
                .origin
                .declaration
                .name()
                .is_some_and(|name| name == "folded")
        })
        .unwrap();
    assert!(body.initializer_code.is_none());
    let recipe = program
        .update_evidence()
        .bodies
        .iter()
        .find(|record| record.requirement.origin.declaration.name() == Some("N"))
        .unwrap();
    assert!(recipe.initializer_code.is_some());
    let initializer = program
        .update_evidence()
        .sources
        .iter()
        .find(|source| source.declaration.name().is_some_and(|name| name == "N"))
        .unwrap();
    assert!(initializer.tokens.windows(7).any(|tokens| {
        tokens
            .iter()
            .map(|token| token.text.as_str())
            .eq(["(", "(", "1", "+", "2", ")", ")"])
    }));
    let bytecode = stripped(&program, &Default::default());
    let graph = bytecode.program();
    let reload = graph.reload.as_ref().unwrap();
    let [commitment] = reload.recipes.as_slice() else {
        panic!("one static initializer")
    };
    let slot =
        &graph.modules[commitment.cell.owner.index()].statics[commitment.cell.index as usize];
    assert_eq!(slot.contract.declaration, initializer.declaration);
    assert!(!commitment.direct.is_empty());
    assert!(!bytecode.instructions(slot.initializer).unwrap().is_empty());
    for role in [
        BodyRole::Ordinary,
        BodyRole::Captured,
        BodyRole::Resume,
        BodyRole::Initializer,
    ] {
        assert!(graph.functions.iter().any(|f| f.role == role), "{role:?}");
    }
}
