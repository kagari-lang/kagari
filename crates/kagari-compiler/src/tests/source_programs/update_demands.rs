use super::{checked, insert, stripped};
use crate::source::{
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{SourceProgramError, lower_program_with_demands},
    work_metrics,
};
use crate::tests::{common::compilation, standard};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{evidence::Demands, program::contract::BodyRole};
use kagari_exec::updates::limits::{Budget, UpdateError};
use kagari_mir::program::VerifiedMirProgram;
use kagari_runtime::compact::LinkError;
use kagari_source::source_database::SourceDatabase;
use kagari_types::{scalar::BuiltinType, ty::Ty};

pub(super) fn history(program: &VerifiedMirProgram) -> Demands {
    let cancel = CancellationToken::default();
    let graph = stripped(program, &cancel);
    Demands::capture(
        &graph,
        &mut Budget::new(Default::default(), &cancel).unwrap(),
    )
    .unwrap()
    .unwrap()
}

#[test]
fn retained_cross_module_calls_compile_after_source_use_disappears() {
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
    let original = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &Default::default(),
        None,
    )
    .unwrap();
    let history = history(&original);
    insert(
        &mut sources,
        "root",
        "use pkg::provider; fn main() -> i32 { 2 }",
    );
    let source = checked(&sources, root);
    let options = MirLoweringOptions {
        optimization: Default::default(),
        ..Default::default()
    };
    let candidate =
        lower_program_with_demands(&compilation(&source), &options, Some(&history)).unwrap();
    let owner = candidate
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["provider"]))
        .unwrap();
    let kept = owner
        .functions
        .iter()
        .find(|function| {
            function
                .instance
                .declaration
                .name()
                .is_some_and(|name| name == "kept")
        })
        .unwrap();
    assert_eq!(kept.instance.arguments, [Ty::builtin(BuiltinType::I32)]);
    assert!(
        candidate
            .update_evidence()
            .targets
            .iter()
            .any(|target| target.body == kept.instance)
    );
    let bytecode = stripped(&candidate, &Default::default());
    assert!(
        bytecode
            .program()
            .functions
            .iter()
            .any(|body| body.identity == kept.instance)
    );
    let next = Demands::capture(
        &bytecode,
        &mut Budget::new(Default::default(), &options.cancel).unwrap(),
    )
    .unwrap()
    .unwrap();
    assert!(next.bodies.contains(&kept.instance));
    let limited = MirLoweringOptions {
        max_generic_instances: 0,
        ..Default::default()
    };
    assert!(lower_program_with_demands(&compilation(&source), &limited, Some(&history)).is_err());
    // An absent body can have an opaque KBC symbol. The compiler must not
    // guess its source. The installation checks the original target itself.
    insert(
        &mut sources,
        "provider",
        "struct Slot<T> { val value:T } pub fn other() -> i32 {0}",
    );
    let missing = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &options,
        Some(&history),
    )
    .unwrap();
    let cancel = &options.cancel;
    let engine = standard::engine(cancel);
    let installed = engine
        .link(stripped(&original, cancel), cancel)
        .unwrap()
        .into_shared();
    let draft = stripped(&missing, cancel);
    assert!(
        matches!(installed.prepare_update(draft.program().clone(),cancel),
            Err(LinkError::RetainedDemand(UpdateError::MissingTarget(id))) if id==kept.instance)
    );
    assert_eq!(
        installed
            .runtime(Default::default())
            .run_entry(cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(41)
    );

    // The named application is available again, but v1's retained layout is not.
    insert(
        &mut sources,
        "provider",
        "pub fn kept<T>(value: T) -> T { value }",
    );
    work_metrics::reset();
    let error = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &options,
        Some(&history),
    )
    .unwrap_err();
    assert!(
        matches!(&error, SourceProgramError::Lowering {
        module,
        error: MirLoweringError::MissingBinding("retained layout declaration"),
    } if module.path_eq(&["provider"])),
        "{error:?}"
    );
    assert_eq!(work_metrics::snapshot().candidates, 0);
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
    let program = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &MirLoweringOptions::default(),
        None,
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
    let program = lower_program_with_demands(
        &compilation(&source),
        &MirLoweringOptions {
            optimization: Default::default(),
            ..Default::default()
        },
        None,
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
