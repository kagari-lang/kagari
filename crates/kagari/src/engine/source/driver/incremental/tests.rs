//! Independent stores for each compiler invocation. These checks compare
//! the actual delivery bytes, not just the number of memo lookups.

use super::*;
use kagari_bytecode::program::contract::Shape;
use kagari_package::{
    modules::VirtualSources,
    project::{ProjectInputs, ProjectOptions},
    workspace::MemberSelection,
};
use kagari_syntax::parser::ParseLimits;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{slice, sync::Mutex};

const COMBAT: &str = include_str!("../../../../../tests/fixtures/sdk/graph/combat/src/lib.kgr");
const RULES: &str = include_str!("../../../../../tests/fixtures/sdk/graph/rules/src/lib.kgr");
const ENTRY: &str = include_str!("../../../../../tests/fixtures/sdk/graph/src/lib.kgr");

fn compile(
    combat: &str,
    rules: &str,
    entry: &str,
    previous: Option<&[Vec<u8>]>,
) -> CompileResult<PackageProduct> {
    compile_with(
        combat,
        rules,
        entry,
        previous,
        ArtifactOptions {
            retain_source: true,
            ..Default::default()
        },
    )
}

fn compile_with(
    combat: &str,
    rules: &str,
    entry: &str,
    previous: Option<&[Vec<u8>]>,
    options: ArtifactOptions,
) -> CompileResult<PackageProduct> {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(Some("/"), &cancel)?;
    let project = graph(combat, rules, entry, Default::default(), &cancel)?;
    let inputs = project.programs().values().next().unwrap();
    Driver::default().build_package(
        &session,
        inputs,
        options,
        previous.map(|previous| QueryInputs {
            toolchain: [19; 32],
            suppliers: BTreeMap::new(),
            previous: previous.into(),
        }),
    )
}

fn graph(
    combat: &str,
    rules: &str,
    entry: &str,
    selection: MemberSelection,
    cancel: &CancellationToken,
) -> CompileResult<ProjectInputs> {
    let mut manifest =
        include_str!("../../../../../tests/fixtures/sdk/graph/Kagari.toml").to_owned();
    if matches!(selection, MemberSelection::Workspace) {
        manifest.push_str("\n[workspace]\nmembers = ['combat', 'loot', 'rules']\n");
    }
    let source = VirtualSources::new(
        [
            ("Kagari.toml".into(), manifest.into()),
            ("src/lib.kgr".into(), entry.into()),
            (
                "combat/Kagari.toml".into(),
                include_str!("../../../../../tests/fixtures/sdk/graph/combat/Kagari.toml").into(),
            ),
            ("combat/src/lib.kgr".into(), combat.into()),
            (
                "loot/Kagari.toml".into(),
                include_str!("../../../../../tests/fixtures/sdk/graph/loot/Kagari.toml").into(),
            ),
            (
                "loot/src/lib.kgr".into(),
                include_str!("../../../../../tests/fixtures/sdk/graph/loot/src/lib.kgr").into(),
            ),
            (
                "rules/Kagari.toml".into(),
                include_str!("../../../../../tests/fixtures/sdk/graph/rules/Kagari.toml").into(),
            ),
            ("rules/src/lib.kgr".into(), rules.into()),
        ],
        cancel,
    )?
    .with_source_id("session-test")?;
    Ok(ProjectInputs::load(
        &source,
        "",
        &ProjectOptions {
            selection,
            ..Default::default()
        },
        cancel,
    )?)
}

fn suppliers(inputs: &ProgramInputs) -> BTreeMap<String, String> {
    inputs
        .packages()
        .keys()
        .map(|selection| {
            (
                selection.family.package_id().as_str().to_owned(),
                selection.family.name().to_owned(),
            )
        })
        .collect()
}

#[test]
fn encode_delivery_binds_only_the_selected_ordered_closure() -> CompileResult<()> {
    let cancel = CancellationToken::default();
    let project = graph(COMBAT, RULES, ENTRY, Default::default(), &cancel)?;
    let inputs = project.programs().values().next().unwrap();
    let mut product = Driver::default().build_package(
        &SourceSession::core(Some("/"), &cancel)?,
        PackageRequest::from(inputs).with_previous_output(&[], &[], &[], None, &cancel),
        ArtifactOptions::default(),
        Some(QueryInputs {
            toolchain: [13; 32],
            previous: Cow::Borrowed(&[]),
            suppliers: BTreeMap::new(),
        }),
    )?;
    let owner = inputs.root().family.package_id();
    let mut names = suppliers(inputs);
    names.remove(owner.as_str());
    let policy = ExportPolicy {
        owner: &owner,
        verify: true,
        suppliers: &names,
    };
    let kind = ArtifactKind::Package;
    let missing = ExportPolicy {
        suppliers: &BTreeMap::new(),
        ..policy
    };
    assert!(matches!(
        product.encode_delivery(kind, missing, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Dependency(
            _
        )))
    ));
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        product.encode_delivery(kind, policy, &stopped),
        Err(CompactArtifactError::Codec(CompactCodecError::Cancelled))
    ));
    let (files, bound) = product.encode_delivery(kind, policy, &cancel).unwrap();
    let bound = bound.unwrap();
    let (root, deps) = files.split_first().unwrap();
    assert!(root.root && root.id == owner.as_str());
    assert!(deps.len() >= 2);
    assert!(
        deps.iter()
            .all(|dep| !dep.root && names.contains_key(&dep.id))
    );
    assert!(deps.windows(2).all(|pair| pair[0].id < pair[1].id));
    let mut bytes: Vec<_> = deps.iter().map(|dep| dep.bytes.as_slice()).collect();
    assert!(Previous::new(&bound, &root.bytes, &bytes, None, &cancel).has_record());
    bytes.swap(0, 1);
    assert!(!Previous::new(&bound, &root.bytes, &bytes, None, &cancel).has_record());
    let standalone = encode_delivery(product.artifact(), kind, policy, &cancel).unwrap();
    assert_eq!(standalone.len(), files.len());
    for (actual, expected) in standalone.iter().zip(&files) {
        assert_eq!(actual.id, expected.id);
        assert_eq!(actual.bytes, expected.bytes);
    }
    assert!(
        product
            .encode_delivery(ArtifactKind::Application, policy, &cancel)
            .unwrap()
            .1
            .is_none()
    );
    Ok(())
}

fn type_arguments(product: &PackageProduct, name: &str) -> Vec<Vec<Ty>> {
    product
        .artifact
        .program()
        .program()
        .functions
        .iter()
        .filter(|body| body.identity.declaration.name() == Some(name))
        .map(|body| body.identity.arguments.clone())
        .collect()
}

fn equivalent(left: &PackageProduct, right: &PackageProduct) {
    assert_eq!(left.fingerprint, right.fingerprint);
    let packages = |product: &PackageProduct| {
        product
            .artifact
            .to_packages(&Default::default())
            .unwrap()
            .into_iter()
            .map(|p| (p.id, p.bytes))
            .collect::<Vec<_>>()
    };
    assert!(
        packages(left) == packages(right),
        "cached and clean packages differ"
    );
}

#[test]
fn derive_edits_rebind_after_reopening_the_generation() -> CompileResult<()> {
    let source = include_str!("../../../../../tests/fixtures/sdk/derive-incremental.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(Some("/"), &cancel)?;
    let driver = Driver::default();
    let mut baseline = None;
    for edit in [
        source.to_owned(),
        format!("// moved\n{source}"),
        source.replace("derive(PartialEq)", "derive(Debug, PartialEq)"),
        source.replace("val salt: i32,", "val salt: i64,"),
        source.replace("self.n == other.n", "self.n != other.n"),
        source.replace("value struct Key", "struct Key"),
        source.replace("type Item = i32", "type Item = i64"),
    ] {
        let project = graph(&edit, RULES, ENTRY, Default::default(), &cancel)?;
        let inputs = project.programs().values().next().unwrap();
        let warm = driver.build_package(
            &session,
            inputs,
            ArtifactOptions {
                retain_source: true,
                ..Default::default()
            },
            Some(QueryInputs {
                toolchain: [19; 32],
                suppliers: BTreeMap::new(),
                previous: Cow::Borrowed(baseline.as_slice()),
            }),
        )?;
        let forced = compile(&edit, RULES, ENTRY, None)?;
        equivalent(&warm, &forced);
        let structure = |name| {
            warm.artifact
                .program()
                .program()
                .modules
                .iter()
                .flat_map(|module| &module.layouts)
                .find_map(|layout| match &layout.shape {
                    Shape::Structure(row) if row.name() == Some(name) => Some(row),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(structure("Key").is_value, edit.contains("value struct Key"));
        let item = if edit.contains("type Item = i64") {
            BuiltinType::I64
        } else {
            BuiltinType::I32
        };
        assert_eq!(structure("Request").fields[0].ty, Ty::builtin(item));
        let generation = warm.generation.unwrap();
        if let Some(previous) = &baseline {
            let reopened = compile(&edit, RULES, ENTRY, Some(slice::from_ref(previous)))?;
            equivalent(&reopened, &forced);
            let bodies = reopened.generation.unwrap().bodies;
            // A warm trivia hit emits no new body records. Independently
            // reopen the original generation for each isolated edit.
            if edit.starts_with("//") {
                assert_eq!(generation.bodies.checked, 0);
                assert_eq!(bodies.reused, bodies.retained);
                // Five ordinary graph functions plus preserve(Request<Mode>).
                assert!(bodies.reused >= 6, "{bodies:?}");
            }
            assert!(bodies.reused >= 2, "{bodies:?}");
        } else {
            baseline = Some(generation.bytes);
        }
    }
    Ok(())
}

#[test]
fn batch_rebinds_nonadjacent_packages_and_drops_the_last_share() -> CompileResult<()> {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(Some("/"), &cancel)?;
    let project = graph(COMBAT, RULES, ENTRY, MemberSelection::Workspace, &cancel)?;
    let roots = project.programs();
    let mut batch = PackageBatch::new(roots.values(), &cancel)?;
    let driver = Driver::default();
    driver.build_package(
        &session,
        batch.select(&roots[""]),
        ArtifactOptions::default(),
        None,
    )?;
    // Checking combat as its own root removes loot from the current documents.
    for name in ["combat", "loot"] {
        let inputs = &roots[name];
        let queries = QueryInputs {
            toolchain: [19; 32],
            suppliers: BTreeMap::new(),
            previous: Cow::Owned(Vec::new()),
        };
        let shared = driver.build_package(
            &session,
            batch.select(inputs),
            ArtifactOptions::default(),
            Some(queries),
        )?;
        let fresh = SourceSession::core(Some("/"), &cancel)?;
        let forced = driver.build_package(&fresh, inputs, ArtifactOptions::default(), None)?;
        equivalent(&shared, &forced);
        let bodies = shared.generation.unwrap().bodies;
        assert_eq!((bodies.checked, bodies.reused), (0, 0), "{name}");
    }
    // An exact product hit does not enter the driver.
    assert_eq!(batch.shared.len(), 1);
    drop(batch.select(&roots["rules"]));
    assert!(batch.shared.is_empty());
    Ok(())
}

#[test]
fn a_joint_build_preserves_supplier_hits_for_the_next_independent_root() -> CompileResult<()> {
    let cancel = CancellationToken::default();
    let driver = Driver::default();
    // Ordinary scalar bodies have exact reads even when the other root's
    // declarations differ. Workspace-guarded bodies need not hit here.
    let rules = "pub fn bonus(n: i32) -> i32 { n }";
    let initial = "pub fn points() -> i32 { rules::bonus(1) }";
    let edited = initial.replace("bonus(1)", "bonus(2)");
    let project = graph(initial, rules, ENTRY, MemberSelection::Workspace, &cancel)?;
    let next = graph(&edited, rules, ENTRY, MemberSelection::Workspace, &cancel)?;
    let roots = project.programs();
    let owner = roots["rules"].root().family.package_id();
    let current = &next.programs()["combat"];
    let fresh = || SourceSession::core(Some("/"), &cancel);
    let forced = driver.build_package(&fresh()?, current, ArtifactOptions::default(), None)?;
    for joint in [true, false] {
        let session = fresh()?;
        let mut batch = PackageBatch::new(roots.values(), &cancel)?;
        let mut history = Vec::new();
        let mut previous = Vec::new();
        for name in if joint {
            &["loot", "combat"][..]
        } else {
            &["combat"][..]
        } {
            let product = driver.build_package(
                &session,
                batch.select(&roots[*name]),
                ArtifactOptions::default(),
                Some(QueryInputs {
                    toolchain: [19; 32],
                    previous: Cow::Borrowed(&[]),
                    suppliers: [(owner.clone(), history.clone())].into(),
                }),
            )?;
            let mut generation = product.generation.unwrap();
            if history.is_empty() {
                history.push(generation.suppliers.remove(&owner).unwrap());
            } else {
                // The already checked supplier needs no second serialization.
                assert!(generation.suppliers.is_empty());
            }
            if *name == "combat" {
                previous.push(generation.bytes);
            }
        }
        let warm = driver.build_package(
            &fresh()?,
            current,
            ArtifactOptions::default(),
            Some(QueryInputs {
                toolchain: [19; 32],
                previous: previous.into(),
                suppliers: [(owner.clone(), history)].into(),
            }),
        )?;
        equivalent(&warm, &forced);
        let bodies = warm.generation.unwrap().bodies;
        assert_eq!((bodies.checked, bodies.reused), (1, 1), "joint={joint}");
    }
    Ok(())
}

#[test]
fn generations_rebind_unchanged_consumers_and_discard_invalid_inputs() -> CompileResult<()> {
    // This control needs an inferred direct call so changing only the
    // argument requests a new specialization. The graph also tests a pinned
    // function value that keeps the original specialization live.
    let direct = include_str!("../../../../../tests/fixtures/sdk/direct-bonus.kgr");
    let initial = compile(direct, RULES, ENTRY, Some(&[]))?;
    let first = initial.generation.unwrap();
    assert_eq!(first.bodies.reused, 0);
    // Two functions in the entry and rules, one per branch.
    assert_eq!(first.bodies.checked, 6);
    assert_eq!(first.bodies.retained, 6, "{:?}", first.bodies);
    let mut previous = [first.bytes];
    // An unrelated type changes the workspace inventory. The two rules
    // bodies and the ordinary call to score have no protocol selection.
    let unrelated = format!("pub struct Spare {{ pub val n: i32 }}\n{RULES}");
    let after_header = compile(direct, &unrelated, ENTRY, Some(&previous))?;
    equivalent(&after_header, &compile(direct, &unrelated, ENTRY, None)?);
    let bodies = after_header.generation.unwrap().bodies;
    assert_eq!((bodies.reused, bodies.checked), (3, 3));
    let updated = direct.replace("19 +", "20 +");
    let shifted = format!("// heading\n\n{ENTRY}");
    let warm = compile(&updated, RULES, &shifted, Some(&previous))?;
    let cold = compile(&updated, RULES, &shifted, None)?;
    equivalent(&warm, &cold);
    let generation = warm.generation.unwrap();
    assert_eq!(
        generation.bodies.reused,
        first.bodies.retained - 1,
        "{:?}",
        generation.bodies
    );
    assert_eq!(generation.bodies.checked, 1);
    let specialized = updated.replace("bonus(1)", "bonus(1.0)");
    let extra = compile(&specialized, RULES, &shifted, Some(&previous))?;
    equivalent(&extra, &compile(&specialized, RULES, &shifted, None)?);
    // Loot still demands bonus<i32>. Combat now demands a separate bonus<f64>.
    let bonus = type_arguments(&extra, "bonus");
    assert_eq!(bonus.len(), 2);
    assert!(bonus.contains(&vec![Ty::builtin(BuiltinType::I32)]));
    assert!(bonus.contains(&vec![Ty::builtin(BuiltinType::F64)]));

    let next = [generation.bytes];
    let promoted = compile(&updated, RULES, &shifted, Some(&next))?;
    equivalent(&promoted, &cold);
    assert_eq!(
        promoted.generation.unwrap().bodies.reused,
        generation.bodies.retained
    );

    // A changed provider signature invalidates the calling expression.
    let incompatible = RULES.replace("bonus<T>(ignored: T)", "bonus(ignored: bool)");
    let diagnostics = |rules: &str, entry: &str, previous| {
        let Err(failure) = compile(&updated, rules, entry, previous) else {
            panic!("expected type checking to fail")
        };
        let report = failure.diagnostics().unwrap();
        report
            .records()
            .iter()
            .map(|record| {
                (
                    record.code.clone(),
                    record.span.unwrap().range,
                    report.excerpt(record.span.unwrap()).unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let errors = diagnostics(&incompatible, &shifted, Some(&next));
    assert!(
        errors
            .iter()
            .any(|(code, _, excerpt)| code == "E0204" && excerpt == "1"),
        "{errors:?}"
    );
    assert_eq!(diagnostics(&incompatible, &shifted, None), errors);

    // The call in main keeps its name, arity, owner, body and resolved
    // target. Only the recorded answer for score can reject the old result.
    let changed = shifted
        .replace("score() -> i32", "score() -> bool")
        .replace("combat::points() + loot::points()", "true");
    let errors = diagnostics(RULES, &changed, Some(&next));
    assert!(
        errors
            .iter()
            .any(|(code, _, excerpt)| code == "E0229" && excerpt == "score()"),
        "{errors:?}"
    );
    assert_eq!(diagnostics(RULES, &changed, None), errors);

    // Only the meaning of a local type annotation changes. Treating
    // this as a scalar-only body would reuse an invalid local binding.
    let annotated = format!(
        "type Rate = i32;\n{}",
        RULES.replace("    1", "    val amount: Rate = 1i32;\n    amount")
    );
    let recorded = compile(&updated, &annotated, &shifted, Some(&[]))?
        .generation
        .unwrap();
    assert_eq!(recorded.bodies.retained, 6);
    let invalid_type = annotated.replace("Rate = i32", "Rate = bool");
    let history = [recorded.bytes];
    let errors = diagnostics(&invalid_type, &shifted, Some(&history));
    assert!(
        errors.iter().any(|(_, _, excerpt)| excerpt == "1i32"),
        "{errors:?}"
    );
    assert_eq!(diagnostics(&invalid_type, &shifted, None), errors);

    let factory = include_str!("../../../../../tests/fixtures/sdk/trait-scope.kgr");
    let checked = compile(&updated, RULES, factory, Some(&[]))?
        .generation
        .unwrap();
    let ambiguous = format!("use crate::types::Other;\n{factory}");
    let with_factory = [checked.bytes];
    let errors = diagnostics(RULES, &ambiguous, Some(&with_factory));
    assert!(
        errors.iter().any(|(code, _, _)| code == "E0112"),
        "{errors:?}"
    );
    assert_eq!(diagnostics(RULES, &ambiguous, None), errors);

    let constant = format!(
        "const RATE: i32 = 1;\n{}",
        RULES.replace("    1", "    RATE")
    );
    let old = compile(&updated, &constant, &shifted, Some(&[]))?;
    let old_generation = [old.generation.unwrap().bytes];
    let changed = constant.replace("= 1;", "= 42;");
    let warm = compile(&updated, &changed, &shifted, Some(&old_generation))?;
    assert_ne!(old.fingerprint, warm.fingerprint);
    equivalent(&warm, &compile(&updated, &changed, &shifted, None)?);

    *previous[0].last_mut().unwrap() ^= 1;
    let damaged = compile(&updated, RULES, &shifted, Some(&previous))?;
    equivalent(&damaged, &cold);
    let invalid = damaged.generation.unwrap();
    assert_eq!(invalid.bodies.reused, 0);
    Ok(())
}

#[test]
fn equal_parameter_types_do_not_make_their_slots_interchangeable() -> CompileResult<()> {
    let entry = include_str!("../../../../../tests/fixtures/sdk/parameter-return.kgr");
    let first = compile(COMBAT, RULES, entry, Some(&[]))?
        .generation
        .unwrap();
    let previous = [first.bytes];
    let shifted = format!("// header\n{entry}");
    let warm = compile(COMBAT, RULES, &shifted, Some(&previous))?;
    equivalent(&warm, &compile(COMBAT, RULES, &shifted, None)?);
    let baseline = warm.generation.unwrap().bodies.reused;
    assert_eq!(baseline, first.bodies.retained);

    let changed = shifted.replace("    left\n", "    right\n");
    let rebound = compile(COMBAT, RULES, &changed, Some(&previous))?;
    equivalent(&rebound, &compile(COMBAT, RULES, &changed, None)?);
    assert_eq!(rebound.generation.unwrap().bodies.reused + 1, baseline);

    let reordered = shifted.replace("choose(a, b)", "choose(b, a)");
    let warm = compile(COMBAT, RULES, &reordered, Some(&previous))?;
    equivalent(&warm, &compile(COMBAT, RULES, &reordered, None)?);
    assert_eq!(warm.generation.unwrap().bodies.reused + 1, baseline);

    // Even with the same caller result and callee constant, the demand
    // in main changed and ignore<f64> needs its own lowered body.
    let new_demand = shifted.replace("ignore(40)", "ignore(40.0)");
    let warm = compile(COMBAT, RULES, &new_demand, Some(&previous))?;
    equivalent(&warm, &compile(COMBAT, RULES, &new_demand, None)?);
    assert_eq!(
        type_arguments(&warm, "ignore"),
        [vec![Ty::builtin(BuiltinType::F64)]]
    );
    assert_eq!(warm.generation.unwrap().bodies.reused + 1, baseline);
    Ok(())
}

// Reopen a fresh SDK for each request. A verdict can skip an unchanged
// consumer but cannot supply its HIR or survive a change outside the block.
#[test]
fn checked_dependency_reuses_only_the_matching_consumer_verdict() -> CompileResult<()> {
    let cancel = CancellationToken::default();
    let driver = Driver::default();
    let fresh = || SourceSession::core(Some("/"), &cancel);
    let inputs = |rules: &str, entry: &str| {
        let graph = graph(COMBAT, rules, entry, Default::default(), &cancel)?;
        Ok::<_, EmbeddingError>(graph.programs().values().next().unwrap().clone())
    };
    let queries = |previous: Vec<Vec<u8>>| {
        Some(QueryInputs {
            toolchain: [13; 32],
            previous: Cow::Owned(previous),
            suppliers: BTreeMap::new(),
        })
    };
    let check = |input: &ProgramInputs, previous: Vec<Vec<u8>>| {
        driver
            .check_package(&fresh()?, input, queries(previous), &cancel)
            .map(Option::unwrap)
    };
    let initial = inputs(RULES, ENTRY)?;
    let edited = RULES.replace("    1", "    123");
    let current = inputs(&edited, ENTRY)?;
    let first = check(&initial, vec![])?;
    let warm = check(&current, vec![first.bytes])?;
    assert_eq!(warm.bodies.checked + warm.bodies.reused, 2);
    let same = check(&current, vec![warm.bytes.clone()])?;
    assert_eq!(same.bodies.checked + same.bodies.reused, 0);

    // The dependency remains valid. Only a consumer can diagnose the
    // changed bonus parameter. A second edited package must also be checked.
    let incompatible = edited.replace("bonus<T>(ignored: T)", "bonus(ignored: bool)");
    for broken in [
        inputs(&incompatible, ENTRY)?,
        inputs(RULES, &ENTRY.replace("    score()", "    false"))?,
    ] {
        let diagnose = |prior| {
            let Err(error) = check(&broken, prior) else {
                panic!("missed consumer error")
            };
            let report = error.diagnostics().unwrap();
            report
                .records()
                .iter()
                .map(|d| {
                    (
                        d.code.clone(),
                        d.span.unwrap().range,
                        report.excerpt(d.span.unwrap()).unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let errors = diagnose(vec![warm.bytes.clone()]);
        assert!(
            errors
                .iter()
                .any(|(code, _, _)| code == "E0204" || code == "E0229"),
            "{errors:?}"
        );
        assert_eq!(errors, diagnose(vec![]));
    }
    let mut damaged = warm.bytes;
    *damaged.last_mut().unwrap() ^= 1;
    assert_eq!(
        check(&current, vec![damaged])?.bodies.checked,
        first.bodies.checked
    );

    let build = |input: &ProgramInputs, record: &[u8], bytes: &[u8]| {
        driver.build_package(
            &fresh()?,
            PackageRequest::from(input).with_previous_output(record, bytes, &[], None, &cancel),
            ArtifactOptions::default(),
            queries(vec![]),
        )
    };
    let mut old = build(&initial, &[], &[])?;
    let forced = driver.build_package(&fresh()?, &current, ArtifactOptions::default(), None)?;
    let other = forced.artifact.to_application_bytes(&cancel).unwrap();
    let kind = ArtifactKind::Application;
    assert_eq!(
        old.artifact.verify_export(&other, &[], &cancel).unwrap(),
        (kind, false)
    );
    let policy = ExportPolicy {
        owner: &initial.root().family.package_id(),
        verify: false,
        suppliers: &suppliers(&initial),
    };
    let wrong = ExportPolicy {
        owner: &PackageId::new("wrong"),
        ..policy
    };
    assert!(matches!(
        old.encode_delivery(kind, wrong, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Invalid(
            "missing selected root in bytecode output"
        )))
    ));
    let (mut files, bound) = old.encode_delivery(kind, policy, &cancel).unwrap();
    assert_eq!(files.len(), 1);
    let bytes = files.remove(0).bytes;
    let bound = bound.unwrap();
    assert!(!Previous::new(&bound, &other, &[], None, &cancel).has_record());
    assert!(
        old.encode_delivery(kind, policy, &cancel)
            .unwrap()
            .1
            .is_none()
    );
    let proof = Generation::from_output(bound.clone());
    let exact = check(&initial, vec![proof.clone()])?;
    assert_eq!(exact.bodies.checked + exact.bodies.reused, 0);
    let projected = check(&current, vec![proof.clone()])?;
    assert_eq!(projected.bodies.checked + projected.bodies.reused, 2);
    let mut damaged_proof = proof;
    *damaged_proof.last_mut().unwrap() ^= 1;
    assert_eq!(
        check(&initial, vec![damaged_proof])?.bodies.checked,
        first.bodies.checked
    );

    // The generic body can be rechecked locally but cannot be spliced
    // into the executable, including alongside an eligible edit.
    let mixed = inputs(&edited.replace("base()\n}", "base() + 1\n}"), ENTRY)?;
    let record = bound.as_slice();
    let rejected = build(&mixed, record, &bytes)?;
    equivalent(
        &rejected,
        &driver.build_package(&fresh()?, &mixed, ArtifactOptions::default(), None)?,
    );
    assert_eq!(
        rejected.generation.unwrap().bodies.checked,
        // The two projected checks precede the complete, independent retry.
        projected.bodies.checked + first.bodies.checked
    );
    let rebuilt = build(&current, record, &bytes)?;
    equivalent(&rebuilt, &forced);
    assert_eq!(rebuilt.generation.unwrap().bodies.checked, 2);
    let fallback = build(&current, record, &bytes[..bytes.len() - 1])?;
    equivalent(&fallback, &forced);
    assert_eq!(
        fallback.generation.unwrap().bodies.checked,
        first.bodies.checked
    );

    // A change outside the eligible block forces the full retry after the
    // callback has changed the same session's limits.
    let wider = inputs(&edited.replace("pub fn base()", "pub fn base( )"), ENTRY)?;
    let full = driver.build_package(&fresh()?, &wider, ArtifactOptions::default(), None)?;
    thread_local! {
        static SESSION: SourceSession =
            SourceSession::core(Some("/"), &CancellationToken::default()).unwrap();
    }
    struct Trace(Mutex<Vec<CompileStage>>);

    impl CompileObserver for Trace {
        fn observe(&self, stage: CompileStage) {
            self.0.lock().unwrap().push(stage);
            if stage == CompileStage::HirLowering {
                SESSION.with(|session| {
                    session.set_parse_limits(ParseLimits {
                        max_nesting: 1,
                        ..Default::default()
                    })
                });
            }
        }
    }

    let trace = Trace(Mutex::default());
    let fallback = SESSION.with(|session| {
        Driver::new(Some(&trace)).build_package(
            session,
            PackageRequest::from(&wider).with_previous_output(record, &bytes, &[], None, &cancel),
            ArtifactOptions::default(),
            queries(vec![]),
        )
    })?;
    assert_eq!(
        *trace.0.lock().unwrap(),
        [
            CompileStage::Parsing,
            CompileStage::HirLowering,
            CompileStage::TypeChecking,
            CompileStage::MirOptimization,
            CompileStage::BytecodeEmission
        ]
    );
    equivalent(&fallback, &full);
    Ok(())
}
