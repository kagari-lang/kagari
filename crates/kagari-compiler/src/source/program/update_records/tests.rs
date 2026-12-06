use super::*;
use crate::tests::common::compilation;
use crate::tests::standard::capture;
use crate::{
    bytecode::lower_program_to_bytecode,
    source::{
        lower::{
            ModuleLowering, ModuleLoweringInputs, instances::MirLoweringOptions, optimize_module,
        },
        program::lower_program_to_mir,
    },
};
use kagari_base::span::Span;
use kagari_bytecode::{
    artifact::{ArtifactCompatibility, KbcArtifact},
    program::{verified::VerifiedBytecodeProgram, verify_program as verify_bytecode_program},
    verifier::BytecodeVerificationError,
};
use kagari_exec::{
    exec_types::{ClosureKind, GeneratedEntry, named::correspondence::DeclarationCorrespondence},
    updates::{
        BodyClassification, CallRequirement, UpdateEvidence,
        correspondence::import_verified_evidence,
        initializers::compare_initializers,
        limits::{Budget, UpdateError},
    },
};
use kagari_mir::{
    codec::{decode_program, encode_program},
    instruction::Instruction,
    program::{ProgramErrorKind, VerifiedMirProgram, verify_program as verify_mir_program},
    verify::verify_mir,
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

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
    let mut database = SemanticDb::default();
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
    let mut database = SemanticDb::default();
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
fn callable_adapters_at_one_site_keep_distinct_generic_parent_instances() {
    let source = include_str!("../../../../tests/fixtures/updates/generic-callable-adapters.kgr");
    let coercion = "Number { value: 2 }";
    let start = source.find(coercion).unwrap();
    let span = Span {
        start,
        end: start + coercion.len(),
    };
    let adapters = |evidence: &UpdateEvidence| {
        let under_run = evidence
            .bodies
            .iter()
            .filter_map(|body| match &body.classification {
                BodyClassification::Adapter(parent) if parent.declaration.name() == Some("run") => {
                    Some((body, parent))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(under_run.len(), 2, "one adapter per run instantiation");
        let identities = [BuiltinType::I32, BuiltinType::Bool].map(|argument| {
            let (adapter, parent) = under_run
                .iter()
                .copied()
                .find(|(_, parent)| parent.arguments == [Ty::builtin(argument)])
                .unwrap_or_else(|| panic!("missing adapter under run<{argument:?}>"));
            let parent_body = evidence
                .bodies
                .iter()
                .find(|body| &body.requirement.origin == parent)
                .expect("adapter parent must be present");
            assert_eq!(
                parent_body.classification,
                BodyClassification::Named(parent.declaration.clone())
            );
            // A real reference from the parent distinguishes ownership from a swapped label.
            assert!(parent_body.requirement.calls.iter().any(|call| matches!(
                call,
                CallRequirement::RetainedBody(target) if target.body == adapter.requirement.origin
            )));
            let [receiver, parameter] = adapter.signature.params.as_slice() else {
                panic!(
                    "expected a receiver and one argument: {:?}",
                    adapter.signature
                );
            };
            let TyKind::Struct(receiver) = receiver.kind() else {
                panic!("Number receiver")
            };
            assert_eq!(receiver.declaration.name(), Some("Number"));
            assert_eq!(*parameter, Ty::builtin(BuiltinType::I32));
            assert_eq!(adapter.signature.result, Ty::builtin(BuiltinType::I32));
            adapter.requirement.origin.clone()
        });
        let [first, second] = identities.each_ref().map(|identity| {
            let Some(GeneratedEntry::CallableAdapter(key)) = identity.generated.as_deref() else {
                panic!("expected a typed callable adapter")
            };
            key
        });
        assert_ne!(first.owner, second.owner);
        assert_eq!(first.site, second.site);
        assert_eq!(first.receiver, second.receiver);
        assert_eq!(first.interface, second.interface);

        let under_adapt = evidence
            .bodies
            .iter()
            .filter_map(|body| match body.requirement.origin.generated.as_deref() {
                Some(GeneratedEntry::CallableAdapter(key))
                    if key.owner.declaration.name() == Some("adapt") =>
                {
                    Some(key)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let [left, right] = under_adapt.as_slice() else {
            panic!("expected two receiver applications at adapt's one site")
        };
        assert_eq!(left.site, right.site);
        assert_eq!(left.interface, right.interface);
        for name in ["Number", "OtherNumber"] {
            assert!(under_adapt.iter().any(|key| {
                matches!((key.receiver).kind(), TyKind::Struct(receiver) if receiver.declaration.name() == Some(name))
                    && key.owner.arguments.as_slice() == std::slice::from_ref(&key.receiver)
            }));
        }
        identities
    };

    let cancel = CancellationToken::default();
    let mir = lexical_program(source);
    let expected = adapters(mir.update_evidence());
    let swap_parent = |evidence: &mut UpdateEvidence| {
        let other = evidence
            .bodies
            .iter()
            .find(|body| body.requirement.origin == expected[1])
            .unwrap()
            .classification
            .clone();
        let body = evidence
            .bodies
            .iter_mut()
            .find(|body| body.requirement.origin == expected[0])
            .unwrap();
        assert!(!other.matches_key(&body.requirement.origin));
        body.classification = other;
    };
    let mut forged_mir = mir.clone().into_unverified();
    swap_parent(&mut forged_mir.update_evidence);
    assert!(matches!(
        verify_mir_program(forged_mir, &cancel).unwrap_err().kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));
    let mir_bytes = encode_program(&mir, &cancel).unwrap();
    let restored = decode_program(&mir_bytes, &cancel).unwrap();
    assert_eq!(adapters(restored.update_evidence()), expected);
    for program in [&mir, &restored] {
        for identity in &expected {
            let target = program.function(identity).unwrap();
            let function = &program.modules()[target.module].functions[target.function.index()];
            assert_eq!(&function.instance, identity);
            assert_eq!(function.debug.source_span, span);
        }
    }

    let bytecode = lower_program_to_bytecode(&restored, &Default::default()).unwrap();
    let mut forged_bytecode = bytecode.to_unverified();
    swap_parent(&mut forged_bytecode.update_evidence);
    assert_eq!(
        verify_bytecode_program(&forged_bytecode, &cancel),
        Err(BytecodeVerificationError::UpdateEvidence(
            UpdateError::InvalidEvidence
        ))
    );
    let artifact = KbcArtifact::from_verified(bytecode, Default::default(), &cancel).unwrap();
    let kbc_bytes = artifact.to_bytes().unwrap();
    let loaded = KbcArtifact::from_bytes(&kbc_bytes)
        .unwrap()
        .into_verified(&ArtifactCompatibility::default(), &cancel)
        .unwrap();
    assert_eq!(
        adapters(&loaded.bytecode().program().update_evidence),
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
    let inputs = ModuleLoweringInputs::new(&input, &options.cancel).unwrap();
    let mut state = ModuleLowering::initialize(module, &inputs, &options).unwrap();
    state
        .process(&Default::default(), &inputs, &options)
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
    assert!(outer_factory.generated.is_none());
    let outer_resume = resume_of(outer_factory).unwrap();
    let closure_at = |owner: &ConcreteFunctionIdentity, expected| {
        lowered.classifications.iter().find_map(|(identity, classification)| {
            matches!(identity.generated.as_deref(), Some(GeneratedEntry::Closure { kind, owner: key, .. }) if *kind == expected && key.as_ref() == owner)
                .then(|| {
                    assert_eq!(*classification, if expected == ClosureKind::Sync {
                        BodyClassification::Closure(owner.clone())
                    } else {
                        BodyClassification::Async(owner.clone())
                    });
                    identity
                })
        }).unwrap()
    };
    let body_for = |id: &ConcreteFunctionIdentity| {
        lowered
            .module
            .functions
            .iter()
            .find(|body| &body.instance == id)
            .unwrap()
    };
    let closure_label = |name| {
        let parent = lowered
            .classifications
            .iter()
            .find_map(|(identity, kind)| {
                matches!(kind, BodyClassification::Named(id) if id.name() == Some(name))
                    .then_some(identity)
            })
            .unwrap();
        &body_for(closure_at(parent, ClosureKind::Sync)).name
    };
    assert_ne!(closure_label("closure"), closure_label("other_closure"));
    let needs_resume = |id: &ConcreteFunctionIdentity| body_for(id).effects.may_suspend;
    let closure_factory = closure_at(outer_resume, ClosureKind::AsyncFactory);
    let closure_resume = resume_of(closure_factory).unwrap();
    let async_block = closure_at(closure_resume, ClosureKind::AsyncBlock);
    let sync_closure = closure_at(async_block, ClosureKind::Sync);
    for (factory, resume) in [
        (outer_factory, outer_resume),
        (closure_factory, closure_resume),
    ] {
        assert!(
            matches!(resume.generated.as_deref(), Some(GeneratedEntry::AsyncResume { factory: key }) if key.as_ref() == factory)
        );
        assert!(needs_resume(resume));
    }
    assert_ne!(outer_resume, closure_resume);
    assert!(!needs_resume(closure_factory));
    assert!(needs_resume(async_block));
    assert!(!needs_resume(sync_closure));
    assert!(resume_of(async_block).is_none());
    let chain = [
        outer_factory,
        outer_resume,
        closure_factory,
        closure_resume,
        async_block,
        sync_closure,
    ];
    for identity in &chain[1..] {
        assert!(identity.declaration.is_root());
        assert_eq!(
            identity.enclosing_declaration(),
            Some(&outer_factory.declaration)
        );
        assert!(identity.arguments.is_empty());
    }

    let cancel = &options.cancel;
    let mir = lower_program_to_mir(&input, &options).unwrap();
    let mir = decode_program(&encode_program(&mir, cancel).unwrap(), cancel).unwrap();
    let bytecode = lower_program_to_bytecode(&mir, &Default::default()).unwrap();
    let artifact = KbcArtifact::from_verified(bytecode, Default::default(), cancel).unwrap();
    let loaded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap())
        .unwrap()
        .into_verified(&ArtifactCompatibility::default(), cancel)
        .unwrap();
    for evidence in [
        mir.update_evidence(),
        &loaded.bytecode().program().update_evidence,
    ] {
        for pair in chain.windows(2) {
            let creator = evidence
                .bodies
                .iter()
                .find(|body| &body.requirement.origin == pair[0])
                .unwrap();
            assert!(creator.requirement.calls.iter().any(|call|
                matches!(call, CallRequirement::RetainedBody(application) if &application.body == pair[1])
            ));
        }
        assert!(
            !evidence
                .targets
                .iter()
                .any(|target| chain[1..].contains(&&target.body))
        );
    }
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
