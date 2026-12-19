use super::*;
use crate::{
    source::{
        lower::{
            ModuleLowering, ModuleLoweringInputs, instances::MirLoweringOptions, optimize_module,
        },
        program::lower_program_with_demands,
    },
    tests::{
        common::{compilation, program_ok, source_free_compact},
        standard::capture,
    },
};
use kagari_base::span::Span;
use kagari_bytecode::{verify::VerifiedCompactProgram, word::Operands};
use kagari_exec::{
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    ids::FunctionRef,
    updates::{BodyClassification, CallRequirement, UpdateError, UpdateEvidence},
};
use kagari_mir::{
    function::MirModule,
    instruction::{Constant, Instruction},
    program::{
        ProgramErrorKind, VerifiedMirProgram, updates::refresh,
        verify_program as verify_mir_program,
    },
    verify::verify_mir,
};
use kagari_runtime::compact::LinkError;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_stdlib::portable;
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
    let published = crate::source::program::lower_program_with_demands(
        &compilation(&checked),
        &Default::default(),
        None,
    )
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
}

#[test]
fn large_literals_keep_original_recipes_and_exact_editable_rows() {
    let literal = "a".repeat(8192);
    let verified = lexical_program(&format!(
        r#"static val S: String = "{literal}";
pub fn large_literal_text() -> String {{ "{literal}" }}"#
    ));
    let recipe = verified
        .update_evidence()
        .bodies
        .iter()
        .find_map(|body| body.initializer_code.clone())
        .unwrap();
    assert!(
        recipe
            .instructions
            .iter()
            .any(|row| row.payload.len() >= literal.len())
    );
    let cancel = Default::default();
    let mut program = verified.into_unverified(&cancel).unwrap();
    verify_mir_program(program.clone(), &cancel).unwrap();
    let text = program
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.functions)
        .find(|function| function.name == "large_literal_text")
        .unwrap();
    let value = text
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.instructions)
        .find_map(|row| match row {
            Instruction::LoadConst {
                constant: Constant::Str(value),
                ..
            } => Some(value),
            _ => None,
        })
        .expect("large literal in exported function");
    assert_eq!(*value, literal);
    value.replace_range(..1, "b");
    assert!(matches!(
        verify_mir_program(program.clone(), &cancel)
            .unwrap_err()
            .kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));
    program.update_evidence = refresh(&program.modules, &program.update_evidence, &cancel).unwrap();
    let refreshed = verify_mir_program(program, &cancel).unwrap();
    assert_eq!(
        refreshed
            .update_evidence()
            .bodies
            .iter()
            .find_map(|body| body.initializer_code.as_ref()),
        Some(&recipe)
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

    lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap()
}

fn initializer_program(text: &str) -> VerifiedCompactProgram {
    let mir = lexical_program(text);
    source_free_compact(&mir, &Default::default())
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
    let cancel = CancellationToken::default();
    let previous = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine()
        .link(initializer_program(source), &cancel)
        .unwrap()
        .into_shared();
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
        previous
            .prepare_update_with::<LinkError>(&cancel, |_| Ok(candidate))
            .unwrap();
    }
    let changed = initializer_program(&source.replace("(|| helper())", "(|| helper() + 0)"));
    assert!(matches!(
        previous.prepare_update_with::<LinkError>(&cancel, |_| Ok(changed)),
        Err(LinkError::InitializerEvidence(
            UpdateError::InitializerChange { .. }
        ))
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
    let cancel = CancellationToken::default();
    let previous = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine()
        .link(initializer_program(source), &cancel)
        .unwrap()
        .into_shared();
    for candidate in [
        format!("/* preceding trivia */{source}"),
        source.replace("self.value + args[0]", "self.value + args[0] + 1"),
        source
            .replace("(Number", "( /* π adapter trivia */ Number")
            .replace("value: 3", "value: /* local trivia */ 3"),
    ] {
        let candidate = initializer_program(&candidate);
        previous
            .prepare_update_with::<LinkError>(&cancel, |_| Ok(candidate))
            .unwrap();
    }
    let changed = initializer_program(&source.replace("value: 3", "value: 4"));
    assert!(matches!(
        previous.prepare_update_with::<LinkError>(&cancel, |_| Ok(changed)),
        Err(LinkError::InitializerEvidence(
            UpdateError::InitializerChange { .. }
        ))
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
                CallRequirement::RetainedBody(target) if target == &adapter.requirement.origin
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
    let mut forged_mir = mir.clone().into_unverified(&Default::default()).unwrap();
    swap_parent(&mut forged_mir.update_evidence.publication);
    assert!(matches!(
        verify_mir_program(forged_mir, &cancel).unwrap_err().kind,
        ProgramErrorKind::Updates(UpdateError::InvalidEvidence)
    ));
    for identity in &expected {
        let target = mir.function(identity).unwrap();
        let function = &mir.modules()[target.module].functions[target.function.index()];
        assert_eq!(&function.instance, identity);
        assert_eq!(function.debug.source_span, span);
    }
}

#[test]
fn body_classification_distinguishes_capture_free_named_closure_and_resume_bodies() {
    let checked = program_ok(include_str!(
        "../../../../tests/fixtures/updates/body-classification.kgr"
    ));
    let input = compilation(&checked);
    let module = input.module(input.root()).unwrap();
    let options = MirLoweringOptions {
        optimization: Default::default(),
        ..Default::default()
    };
    let inputs = ModuleLoweringInputs::new(&input, &options.cancel).unwrap();
    let mut state = ModuleLowering::initialize(module, &inputs, &options).unwrap();
    state
        .process(&Default::default(), &inputs, &options)
        .unwrap();
    let lowered = state.finish(&inputs, &options).unwrap();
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
            .as_mir()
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
    let mir = lower_program_with_demands(&input, &options, None).unwrap();

    let loaded = source_free_compact(&mir, cancel);
    let mut current = loaded
        .program()
        .functions
        .iter()
        .position(|f| &f.identity == chain[0])
        .map(FunctionRef::new)
        .unwrap();
    for _ in &chain[1..] {
        current = loaded
            .instructions(current)
            .unwrap()
            .iter()
            .find_map(|word| match word.operands {
                Operands::MakeClosure { target, .. } | Operands::MakeFuture { target, .. } => {
                    Some(FunctionRef::new(target as usize))
                }
                _ => None,
            })
            .expect("nested body creation");
    }
    {
        let evidence = mir.update_evidence();
        for pair in chain.windows(2) {
            let creator = evidence
                .bodies
                .iter()
                .find(|body| &body.requirement.origin == pair[0])
                .unwrap();
            assert!(creator.requirement.calls.iter().any(
                |call| matches!(call, CallRequirement::RetainedBody(body) if body == pair[1])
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
    assert!(has_unfolded_sum(lowered.module.as_mir()));
    let verified = verify_mir(lowered.module.into_module(), &options.cancel).unwrap();
    let optimized = optimize_module(verified, &options).unwrap();
    assert!(!has_unfolded_sum(&optimized));
}
