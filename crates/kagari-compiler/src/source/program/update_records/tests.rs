use super::*;
use crate::tests::common::compilation;
use crate::tests::standard::capture;
use crate::{
    bytecode::lower_program_to_bytecode,
    source::lower::{
        ModuleLowering, ModuleLoweringInputs,
        instances::{MirLoweringOptions, bridge_identities::BridgeIdentities},
        optimize_module,
    },
};
use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
use kagari_common::span::Span;
use kagari_contract::{
    types::named::correspondence::DeclarationCorrespondence,
    updates::{
        BodyClassification,
        correspondence::import_verified_evidence,
        initializers::compare_initializers,
        limits::{Budget, UpdateError},
    },
};
use kagari_hir::analysis::AnalysisDatabase;
use kagari_mir::{
    codec::{decode_program, encode_program},
    instruction::Instruction,
    program::VerifiedMirProgram,
    verify::verify_mir,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]
fn only_static_expressions_retain_computation_and_all_bodies_keep_authored_owners() {
    let mut sources = SourceDatabase::default();
    let root = sources.set("updates.kgr", r#"
use std::hash::Hash;
struct Key<T> { val value: T }
impl<T: PartialEq> PartialEq for Key<T> { fn eq(self, other: Self) -> bool { self.value == other.value } }
impl<T: Eq> Eq for Key<T> {}
impl<T: Eq + Hash> Hash for Key<T> { fn hash(self) -> i64 { self.value.hash() } }
const C: i32 = 2;
fn unused<T>(x: T) -> i32 { C + 1 }
fn helper() -> i32 { C + 1 }
static val N: i32 = ((helper() + C));
static val CALLBACK: fn() -> i32 = || helper();
"#.into(), SourceLayer::Base).unwrap();
    let mut database = AnalysisDatabase::default();
    let checked = database
        .snapshot(capture(sources.snapshot()), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    let inputs = collect(&compilation(&checked), &Default::default()).unwrap();
    let published =
        crate::source::program::lower_program_to_mir(&compilation(&checked), &Default::default())
            .unwrap();
    assert_eq!(
        published.update_evidence().sources.len(),
        inputs.sources.len()
    );
    let owner = checked.root().lowered.source.module_identity();
    let local = |id: &DefinitionId| id.module() == owner;
    let initializers = inputs
        .initializers
        .iter()
        .filter(|initializer| local(&initializer.declaration))
        .collect::<Vec<_>>();
    assert_eq!(initializers.len(), 2);
    for source in &inputs.sources {
        if !inputs
            .initializers
            .iter()
            .any(|initializer| initializer.declaration == source.declaration)
        {
            assert!(source.generic.is_none());
            assert!(source.tokens.is_empty());
            assert!(source.inputs.is_empty());
            assert!(source.calls.is_empty());
        }
        assert!(source.bodies.is_empty());
    }
    let unused = inputs
        .sources
        .iter()
        .find(|source| local(&source.declaration) && source.declaration.name().unwrap() == "unused")
        .unwrap();
    assert!(unused.generic.is_none());
    assert!(unused.inputs.is_empty());
    let initializer = inputs
        .sources
        .iter()
        .find(|source| local(&source.declaration) && source.declaration.name().unwrap() == "N")
        .unwrap();
    assert!(
        initializer
            .tokens
            .iter()
            .map(|token| token.text.as_str())
            .eq(["(", "(", "helper", "(", ")", "+", "C", ")", ")",])
    );
    assert!(initializer.inputs.iter().any(|input| matches!(input,
        CanonicalOperand::Declaration(id) if id.name().unwrap() == "helper"
    )));
    let published = published.update_evidence();
    for body in &published.bodies {
        let owners = published
            .sources
            .iter()
            .filter(|source| source.bodies.contains(&body.requirement.origin))
            .collect::<Vec<_>>();
        if matches!(body.classification, BodyClassification::IntrinsicAdapter(_)) {
            assert!(owners.is_empty());
        } else {
            assert_eq!(owners.len(), 1);
        }
    }
    let callback = published
        .sources
        .iter()
        .find(|source| {
            local(&source.declaration) && source.declaration.name().unwrap() == "CALLBACK"
        })
        .unwrap();
    assert!(
        callback
            .bodies
            .iter()
            .any(|identity| published.bodies.iter().any(|body| {
                body.requirement.origin == *identity
                    && matches!(body.classification, BodyClassification::Closure(_))
            }))
    );
    let body = callback.bodies[0].clone();
    let attached = attach_bodies(
        &published.sources,
        vec![(callback.declaration.clone(), body.clone())],
        &Default::default(),
    )
    .unwrap();
    assert_eq!(attached, published.sources);
    assert_eq!(
        attach_bodies(
            &published.sources,
            vec![(unused.declaration.clone(), body)],
            &Default::default()
        ),
        Err(DefinitionReferenceError::InvalidContract)
    );
}

fn lexical_program(text: &str) -> VerifiedMirProgram {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("lexical.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let checked = database
        .snapshot(capture(sources.snapshot()), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();

    crate::source::program::lower_program_to_mir(&compilation(&checked), &Default::default())
        .unwrap()
}

fn initializer_program(text: &str) -> VerifiedBytecodeProgram {
    let mir = lexical_program(text);
    // Source-free projection carries the preserved MIR and independently checked
    // bytecode recipes, so comparison exercises both executable vocabularies.
    let bytes = encode_program(&mir, &Default::default()).unwrap();
    let decoded = decode_program(&bytes, &Default::default()).unwrap();
    lower_program_to_bytecode(&decoded, &Default::default()).unwrap()
}

fn compare_static_programs(
    previous: &VerifiedBytecodeProgram,
    candidate: &VerifiedBytecodeProgram,
) -> Result<(), UpdateError> {
    let cancel = CancellationToken::default();
    let mut budget = Budget::new(Default::default(), &cancel).unwrap();
    let mut correspondence = DeclarationCorrespondence::new();
    let mut import = |program: &VerifiedBytecodeProgram| {
        let inventory = program
            .program()
            .modules
            .iter()
            .flat_map(|module| module.named_declarations.iter().cloned())
            .collect::<Vec<_>>();
        import_verified_evidence(
            &mut correspondence,
            &program.program().update_evidence,
            &inventory,
            &mut budget,
        )
        .unwrap()
    };
    let old = import(previous);
    let new = import(candidate);
    compare_initializers(&old, &new, &mut budget)
}

#[test]
fn static_closure_identity_ignores_preceding_expressions_and_trivia() {
    let source = r#"
fn helper() -> i32 { 1 }
static val CALLBACK: fn() -> i32 = || helper();
static val NESTED: fn() -> fn() -> i32 = || (|| helper());
static val SIBLINGS: fn() -> i32 = {
    val first = || helper();
    val second = || helper();
    || first() + second()
};
static val ASYNC: fn() -> Future<i32> = async || { (async { helper() }).await };
"#;
    let previous = initializer_program(source);
    for candidate in [
        source.replace("{ 1 }", "{ 1 + 1 }"),
        format!("\n/* preceding trivia */\n{source}"),
        source
            .replace("||", "|| /* π inline trivia */")
            .replace("helper()", "helper ( )"),
        source.replace(
            "fn helper()",
            "fn unrelated() -> i32 { val extra = 1 + 2; extra } fn helper()",
        ),
    ] {
        let candidate = initializer_program(&candidate);
        assert_eq!(compare_static_programs(&previous, &candidate), Ok(()));
    }
    let changed = initializer_program(&source.replace("(|| helper())", "(|| helper() + 0)"));
    assert!(matches!(
        compare_static_programs(&previous, &changed),
        Err(UpdateError::InitializerChange { .. })
    ));
}

#[test]
fn static_callable_adapter_identity_ignores_preceding_trivia() {
    let source = r#"
struct Number { val value: i32 }
impl Fn<(i32,)> for Number {
    type Output = i32;
    fn call(self, args: (i32,)) -> i32 { self.value + args[0] }
}
static val CALLBACK: fn(i32) -> i32 = (Number { value: 2 });
static val FACTORY: fn() -> fn(i32) -> i32 = || (Number { value: 2 });
static val SIBLINGS: fn(i32) -> i32 = {
    val first: fn(i32) -> i32 = (Number { value: 2 });
    val second: fn(i32) -> i32 = Number { value: 3 };
    |value: i32| first(value) + second(value)
};
"#;
    let previous = initializer_program(source);
    for candidate in [
        format!("/* preceding trivia */{source}"),
        source.replace("self.value + args[0]", "self.value + args[0] + 1"),
        source
            .replace("(Number", "( /* π adapter trivia */ Number")
            .replace("value: 3", "value: /* local trivia */ 3"),
    ] {
        let candidate = initializer_program(&candidate);
        assert_eq!(compare_static_programs(&previous, &candidate), Ok(()));
    }
    let changed = initializer_program(&source.replace("value: 3", "value: 4"));
    assert!(matches!(
        compare_static_programs(&previous, &changed),
        Err(UpdateError::InitializerChange { .. })
    ));
}

#[test]
fn function_lexical_sites_keep_identities_and_track_exact_debug_spans() {
    let source = include_str!("../../../../tests/fixtures/updates/lexical-sites.kgr");
    let snippets = [
        "Number { value: 2 }",
        "Number { value: 3 }",
        "|| Number { value: 4 }",
        "Number { value: 4 }",
    ];
    let sites = |program: &VerifiedMirProgram, text: &str, snippets: [&str; 4]| {
        let module = program
            .modules()
            .iter()
            .find(|module| &module.identity == program.root())
            .unwrap();
        snippets.map(|snippet| {
            let start = text.find(snippet).unwrap();
            let span = Span {
                start,
                end: start + snippet.len(),
            };
            let function = module
                .functions
                .iter()
                .find(|function| function.debug.source_span == span)
                .unwrap_or_else(|| panic!("no generated body at {snippet:?}"));
            let evidence = program
                .update_evidence()
                .bodies
                .iter()
                .find(|body| body.requirement.origin == function.instance)
                .unwrap();
            (function.instance.clone(), evidence.classification.clone())
        })
    };
    let expected = sites(&lexical_program(source), source, snippets);
    let [first, second, closure, nested] = &expected;
    assert!(matches!(&first.1, BodyClassification::Adapter(parent)
        if parent.declaration.name().unwrap() == "convert"));
    assert_eq!(first.1, second.1);
    assert_ne!(first.0, second.0);
    assert!(matches!(&closure.1, BodyClassification::Closure(parent)
        if parent.declaration.name().unwrap() == "factory"));
    assert_eq!(nested.1, BodyClassification::Adapter(closure.0.clone()));

    let trivia =
        format!("\n/* leading trivia */\n{source}").replace("value: 3", "value: /* π */ 3");
    let mut edited_snippets = snippets;
    edited_snippets[1] = "Number { value: /* π */ 3 }";
    assert_eq!(
        sites(&lexical_program(&trivia), &trivia, edited_snippets),
        expected
    );

    let earlier_code = source.replace("    1\n", "    1 + 1\n");
    assert_eq!(
        sites(&lexical_program(&earlier_code), &earlier_code, snippets),
        expected
    );
}

#[test]
fn body_classification_distinguishes_capture_free_named_closure_and_resume_bodies() {
    let checked = crate::tests::common::program_ok(include_str!(
        "../../../../tests/fixtures/updates/body-classification.kgr"
    ));
    let input = compilation(&checked);
    let module = input.module(input.root()).unwrap();
    let options = MirLoweringOptions {
        optimization: Some(Default::default()),
        ..Default::default()
    };
    let inputs = ModuleLoweringInputs::new(&input);
    let mut bridges = BridgeIdentities::default();
    let mut state = ModuleLowering::initialize(module, &inputs, &options, &mut bridges).unwrap();
    state
        .process(&Default::default(), &inputs, &options, &mut bridges)
        .unwrap();
    let lowered = state.snapshot(&inputs, &options).unwrap();
    for name in ["named", "inner", "asynchronous"] {
        assert!(
            lowered
                .classifications
                .iter()
                .any(|(_, classification)| matches!(classification,
            BodyClassification::Named(id) if id.name().unwrap() == name))
        );
    }
    assert!(
        lowered
            .classifications
            .iter()
            .any(|(_, kind)| matches!(kind, BodyClassification::Closure(_)))
    );
    let outer_factory = lowered
        .classifications
        .iter()
        .find_map(|(identity, kind)| {
            matches!(kind, BodyClassification::Named(id) if id.name() == Some("asynchronous"))
                .then_some(identity)
        })
        .unwrap();
    let resume_of = |factory: &ConcreteFunctionIdentity| {
        let mut resumes = lowered
            .classifications
            .iter()
            .filter_map(|(identity, kind)| {
                matches!(kind, BodyClassification::Resume(parent) if parent == factory)
                    .then_some(identity)
            });
        let resume = resumes.next();
        assert!(
            resumes.next().is_none(),
            "at most one resume body for {factory:?}"
        );
        resume
    };
    let outer_resume = resume_of(outer_factory).unwrap();
    let children = lowered
        .classifications
        .iter()
        .filter_map(|(identity, kind)| {
            matches!(kind, BodyClassification::Async(parent) if parent == outer_resume)
                .then_some(identity)
        })
        .collect::<Vec<_>>();
    let [_, _] = children.as_slice() else {
        panic!("expected an async closure and an async block")
    };
    let needs_resume = |id: &ConcreteFunctionIdentity| {
        lowered
            .module
            .functions
            .iter()
            .find(|body| &body.instance == id)
            .unwrap()
            .effects
            .may_suspend
    };
    let closure_factory = children
        .iter()
        .copied()
        .find(|id| !needs_resume(id))
        .unwrap();
    let async_block = children
        .iter()
        .copied()
        .find(|id| needs_resume(id))
        .unwrap();
    let closure_resume = resume_of(closure_factory).unwrap();
    assert_ne!(outer_resume, closure_resume);
    assert!(needs_resume(outer_resume));
    assert!(needs_resume(closure_resume));
    assert!(resume_of(async_block).is_none());
    assert!(lowered.classifications.iter().any(
        |(_, kind)| matches!(kind, BodyClassification::StaticInitializer(id)
        if id.name().unwrap() == "VALUE")
    ));
    let has_unfolded_sum = |module: &MirModule| {
        module
            .functions
            .iter()
            .find(|function| function.instance.declaration.name().unwrap() == "folded")
            .unwrap()
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| {
                matches!(
                    instruction,
                    Instruction::Binary { .. } | Instruction::Numeric { .. }
                )
            })
    };
    assert!(has_unfolded_sum(&lowered.module));
    let verified = verify_mir(lowered.module, &options.cancel).unwrap();
    let optimized = optimize_module(verified, &options).unwrap();
    assert!(!has_unfolded_sum(&optimized));
}
