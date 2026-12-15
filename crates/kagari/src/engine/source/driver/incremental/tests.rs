//! Independent stores for each compiler invocation. These checks compare
//! the actual delivery bytes, not just the number of memo lookups.

use super::*;
use kagari_package::{modules::VirtualSources, project::ProjectInputs};

const COMBAT: &str = include_str!("../../../../../tests/fixtures/sdk/graph/combat/src/lib.kgr");
const RULES: &str = include_str!("../../../../../tests/fixtures/sdk/graph/rules/src/lib.kgr");
const ENTRY: &str = include_str!("../../../../../tests/fixtures/sdk/graph/src/lib.kgr");

fn compile(
    combat: &str,
    rules: &str,
    entry: &str,
    previous: Option<&[Vec<u8>]>,
) -> CompileResult<PackageProduct> {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(Some("/"), &cancel)?;
    let source = VirtualSources::new(
        [
            (
                "Kagari.toml".into(),
                include_str!("../../../../../tests/fixtures/sdk/graph/Kagari.toml").into(),
            ),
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
        &cancel,
    )?
    .with_source_id("session-test")?;
    let project = ProjectInputs::load(&source, "", &Default::default(), &cancel)?;
    let inputs = project.programs().values().next().unwrap();
    let options = ArtifactOptions {
        retain_source: true,
        ..Default::default()
    };
    Driver::default().build_package(
        &session,
        inputs,
        options,
        previous.map(|previous| QueryInputs {
            toolchain: [19; 32],
            previous,
        }),
    )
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
fn generations_rebind_unchanged_consumers_and_discard_invalid_inputs() -> CompileResult<()> {
    let initial = compile(COMBAT, RULES, ENTRY, Some(&[]))?;
    let first = initial.generation.unwrap();
    assert_eq!(first.bodies.reused, 0);
    // Two functions in the entry and rules, one per branch.
    assert_eq!(first.bodies.checked, 6);
    assert_eq!(first.bodies.retained, 6, "{:?}", first.bodies);
    let mut previous = [first.bytes];
    let updated = COMBAT.replace("19 +", "20 +");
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
    let next = [generation.bytes];
    let promoted = compile(&updated, RULES, &shifted, Some(&next))?;
    equivalent(&promoted, &cold);
    assert_eq!(
        promoted.generation.unwrap().bodies.reused,
        generation.bodies.retained
    );

    // A changed provider signature invalidates the calling expression.
    let incompatible = RULES.replace("bonus<T>(ignored: T)", "bonus(ignored: bool)");
    let diagnostics = |previous| {
        let Err(failure) = compile(&updated, &incompatible, &shifted, previous) else {
            panic!("expected argument type mismatch")
        };
        let report = failure.diagnostics().unwrap();
        report
            .records()
            .iter()
            .map(|record| {
                (
                    record.code.clone(),
                    report.excerpt(record.span.unwrap()).unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let errors = diagnostics(Some(&next));
    assert!(
        errors
            .iter()
            .any(|(code, excerpt)| code == "E0204" && excerpt == "1"),
        "{errors:?}"
    );
    assert_eq!(diagnostics(None), errors);

    *previous[0].last_mut().unwrap() ^= 1;
    let damaged = compile(&updated, RULES, &shifted, Some(&previous))?;
    equivalent(&damaged, &cold);
    assert_eq!(damaged.generation.unwrap().bodies.reused, 0);
    Ok(())
}
