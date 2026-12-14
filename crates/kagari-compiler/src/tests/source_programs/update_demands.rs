use super::{checked, insert, stripped};
use crate::source::{
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{SourceProgramError, lower_program_with_demands},
    work_metrics,
};
use crate::tests::{common::compilation, standard};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    exec_types::named::{
        NamedContract, NamedDeclaration, correspondence::DeclarationCorrespondence,
    },
    updates::{BodyClassification, DemandEnvelope, demands::publication_demands, limits::Budget},
};
use kagari_mir::program::VerifiedMirProgram;
use kagari_source::source_database::SourceDatabase;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::collections::HashSet;

pub(super) fn history(program: &VerifiedMirProgram) -> (DemandEnvelope, Vec<NamedDeclaration>) {
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Default::default(), &cancel).unwrap();
    let demands = publication_demands(program.update_evidence(), &mut budget).unwrap();
    let headers = program
        .modules()
        .iter()
        .flat_map(|module| module.abi.named_declarations.iter().cloned())
        .filter(|record| matches!(record.contract, NamedContract::Implementation(_)))
        .collect::<Vec<_>>();
    // Runtime retains demands with implementation owners normalized by their authored headers.
    let mut correspondence = DeclarationCorrespondence::new();
    let demands = correspondence
        .import(&demands, headers.iter().cloned(), &cancel)
        .unwrap();
    let headers = correspondence
        .import(&headers, headers.iter().cloned(), &cancel)
        .unwrap();
    let mut seen = HashSet::new();
    let headers = headers
        .into_iter()
        .filter(|record| seen.insert(record.declaration.clone()))
        .collect();
    (demands, headers)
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
    let (history, headers) = history(&original);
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
        lower_program_with_demands(&compilation(&source), &options, Some((&history, &headers)))
            .unwrap();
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
            .update_evidence
            .targets
            .iter()
            .any(|target| target.body == kept.instance)
    );
    assert_eq!(
        bytecode.program().update_evidence.sources.len(),
        candidate.update_evidence().sources.len()
    );
    assert_eq!(
        bytecode.program().update_evidence.bodies.len(),
        candidate.update_evidence().bodies.len()
    );
    for (before, after) in candidate
        .update_evidence()
        .bodies
        .iter()
        .zip(&bytecode.program().update_evidence.bodies)
    {
        assert_eq!(before.initializer_code, after.initializer_code);
        assert_eq!(before.classification, after.classification);
    }
    let limited = MirLoweringOptions {
        max_generic_instances: 0,
        ..Default::default()
    };
    assert!(
        lower_program_with_demands(&compilation(&source), &limited, Some((&history, &headers)))
            .is_err()
    );
    insert(&mut sources, "provider", "pub fn other() -> i32 { 0 }");
    work_metrics::reset();
    let error = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &options,
        Some((&history, &headers)),
    )
    .unwrap_err();
    assert!(matches!(error, SourceProgramError::Lowering {
        module,
        error: MirLoweringError::MissingBinding("concrete interface slot application"),
    } if module.path_eq(&["provider"])));
    assert_eq!(work_metrics::snapshot().candidates, 0);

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
        Some((&history, &headers)),
    )
    .unwrap_err();
    assert!(matches!(error, SourceProgramError::Lowering {
        module,
        error: MirLoweringError::MissingBinding("struct layout template"),
    } if module.path_eq(&["provider"])));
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
    let projected = bytecode
        .program()
        .update_evidence
        .bodies
        .iter()
        .find(|candidate| candidate.requirement.origin == body.requirement.origin)
        .unwrap();
    assert!(projected.initializer_code.is_none());
    let compact_recipe = bytecode
        .program()
        .update_evidence
        .bodies
        .iter()
        .find(|record| record.requirement.origin == recipe.requirement.origin)
        .unwrap();
    assert_eq!(compact_recipe.initializer_code, recipe.initializer_code);
    assert_ne!(projected.actual_format, body.actual_format);
    let classifications = bytecode
        .program()
        .update_evidence
        .bodies
        .iter()
        .map(|body| &body.classification)
        .collect::<Vec<_>>();
    for name in ["local", "asynchronous"] {
        assert!(
            classifications.iter().any(
                |kind| matches!(kind, BodyClassification::Named(id) if id.name() == Some(name))
            )
        );
    }
    assert!(
        classifications
            .iter()
            .any(|kind| matches!(kind, BodyClassification::Closure(_)))
    );
    assert!(
        classifications
            .iter()
            .any(|kind| matches!(kind, BodyClassification::Async(_)))
    );
    assert!(
        classifications
            .iter()
            .any(|kind| matches!(kind, BodyClassification::Resume(_)))
    );
    assert!(
        classifications
            .iter()
            .any(|kind| matches!(kind, BodyClassification::StaticInitializer(_)))
    );
}
