//! An external contract supplies compiler inputs but no executable callbacks.

use crate::{support::Project, ui::wire};
use kagari::{ArtifactInput, Engine, Error, Executable};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifactError, wire::CompactCodecError};
use kagari_source::declaration_tree;
use std::{collections::HashSet, fs};

const SOURCE: &str = include_str!("fixtures/host-contract.kgr");
const BINDING: &str = "--host-contract=api=game.contract";

fn rules_project(cancel: &CancellationToken) -> kagari::Result<(Project, Engine)> {
    let project = Project::new();
    project.write("Kagari.toml", "[package]\nname='rules'\nversion='1.0.0'");
    project.write("src/lib.kgr", SOURCE);
    let engine = Engine::builder()
        .with_stdlib()
        .module("game", |m| m.func("score", |amount: i32| amount * 2))?
        .build()?;
    fs::write(
        project.0.join("game.contract"),
        engine.host_contract().unwrap().to_bytes(cancel)?,
    )?;
    Ok((project, engine))
}

#[test]
fn watch_publishes_successive_host_patches_across_a_failed_edit() -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let (project, engine) = rules_project(&cancel)?;
    // Even on first use, a watch cannot claim an uninitialized cache profile.
    let conflict = project.run(&["build", "--watch", "-o", "target/kagari/dev", BINDING]);
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("overlaps the managed store"));
    assert!(!project.0.join("target/kagari").exists());
    let watch = project.watch(&[
        "build",
        "--watch",
        "--manifest-path",
        "Kagari.toml",
        "-o",
        "live",
        BINDING,
    ]);
    let live = project.0.join("live");
    watch.wait_for("root.kbc");
    let program = engine.load_file(live.join("root.kbc"))?.into_shared();
    let main = program.bind::<(), i32>("main")?;
    let owner = program.function_metadata("main").unwrap().declaration;
    let owners = HashSet::from([owner.module().clone()]);
    let mut actor = program.actor();
    assert_eq!(actor.call(main, ())?, 42);

    let edit = |text: &str| {
        project.write("next.kgr", text);
        fs::rename(project.0.join("next.kgr"), project.0.join("src/lib.kgr"))
    };
    edit(&SOURCE.replace("21", "22"))?;
    watch.wait_for("1.kpat");
    let first = fs::read(live.join("1.kpat"))?;
    program.publish(program.prepare_patch(&first, &owners, &cancel)?)?;
    assert_eq!(actor.call(main, ())?, 44);
    assert!(matches!(
        program.prepare_patch(&first, &owners, &cancel),
        Err(Error::Artifact(error)) if matches!(*error, CompactArtifactError::Codec(CompactCodecError::Predecessor))
    ));

    edit(&SOURCE.replace("api::score(amount)", "api::score(amount) == 0"))?;
    watch.wait_for("E0229");
    assert!(!live.join("2.kpat").exists());
    edit(&SOURCE.replace("21", "23"))?;
    watch.wait_for("2.kpat");
    let second = fs::read(live.join("2.kpat"))?;
    program.publish(program.prepare_patch(&second, &owners, &cancel)?)?;
    assert_eq!(actor.call(main, ())?, 46);
    Ok(())
}

#[test]
fn host_contract_drives_source_checks_reuse_and_runtime_admission() -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let (project, engine) = rules_project(&cancel)?;
    let contract = project.0.join("game.contract");

    for command in ["check", "lint"] {
        let output = project.run(&[command, "--tests", BINDING]);
        assert!(output.status.success(), "{output:?}");
    }
    let build = ["build", BINDING, "--message-format=json"];
    let compile = [
        "compile",
        "src/lib.kgr",
        BINDING,
        "--name=rules",
        "--emit=kbc,dep-info",
        "--incremental=cache",
        "--out-dir=dist",
        "--message-format=json",
    ];
    let built = project.run(&build);
    let report = wire::report(&built, "build", [1, 0, 0]);
    let [package] = report.artifacts.as_slice() else {
        panic!("{report:?}")
    };
    let program = engine.load_bytes(&fs::read(&package.path)?)?;
    assert_eq!(
        program.actor().call(program.bind::<(), i32>("main")?, ())?,
        42
    );
    let run = project.run(&["run", &package.path]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(
        error.contains("game") && error.contains("configured embedding host"),
        "{error}"
    );

    let standalone = project.run(&compile);
    wire::report(&standalone, "build", [1, 0, 0]);
    let rule = fs::read_to_string(project.0.join("dist/rules.d"))?;
    assert!(
        rule.contains("lib.kgr") && rule.contains("game.contract"),
        "{rule}"
    );

    // Identical declarations at a different path can reuse code. The depfile
    // must still name the inputs supplied by this invocation.
    fs::copy(&contract, project.0.join("moved.contract"))?;
    let mut moved = compile;
    moved[2] = "--host-contract=api=moved.contract";
    let reused = project.run(&moved);
    wire::report(&reused, "build", [1, 0, 0]);
    let rule = fs::read_to_string(project.0.join("dist/rules.d"))?;
    assert!(
        rule.contains("moved.contract") && !rule.contains("game.contract"),
        "{rule}"
    );

    // A library records its own Host inputs. The consumer must supply
    // compatible evidence even with a fully populated executable cache.
    let library = project.run(&[
        "compile",
        "src/lib.kgr",
        BINDING,
        "--kind=lib",
        "--out-dir=lib",
    ]);
    assert!(library.status.success(), "{library:?}");
    project.write("caller.kgr", include_str!("fixtures/units/caller.kgr"));
    let caller = [
        "compile",
        "caller.kgr",
        "--extern=rules=lib",
        BINDING,
        "--strip-debug",
        "--incremental=cache",
        "--message-format=json",
    ];
    let linked = wire::report(&project.run(&caller), "build", [1, 0, 0]);
    let [root] = linked.artifacts.as_slice() else {
        panic!("{linked:?}")
    };
    let [dep] = root.dependencies.as_slice() else {
        panic!("{root:?}")
    };
    let bytes = fs::read(project.0.join(dep))?;
    let program = engine
        .load(ArtifactInput::file(&project.0.join(&root.path)).with_dependencies(&[&bytes]))?;
    assert_eq!(
        program.actor().call(program.bind::<(), i32>("main")?, ())?,
        42
    );

    // Neither cache may hide a changed signature at the same path.
    let wide = Engine::builder()
        .module("game", |m| m.func("score", |_: i64| 0i32))?
        .build()?;
    fs::write(&contract, wide.host_contract().unwrap().to_bytes(&cancel)?)?;
    let stale = project.run(&caller);
    assert_eq!(stale.status.code(), Some(1), "{stale:?}");
    assert!(
        String::from_utf8_lossy(&stale.stdout)
            .contains("incompatible compiler options or providers"),
        "{stale:?}"
    );
    for output in [project.run(&build), project.run(&compile)] {
        let failed = wire::report(&output, "build", [0, 1, 0]);
        assert!(failed.artifacts.is_empty());
        let [error] = failed.diagnostics.as_slice() else {
            panic!("{failed:?}")
        };
        assert_eq!(error.code, "E0204", "{error:?}");
        let location = error.location.as_ref().unwrap();
        assert_eq!(&SOURCE[location.byte_start..location.byte_end], "amount");
        assert!(
            error
                .notes
                .iter()
                .any(|note| note.contains("score") && note.contains("i64")),
            "{error:?}"
        );
    }

    // Even the SDK's own editor declaration lacks executable contract evidence.
    let editor = project.0.join("editor");
    wide.export_declarations(&editor)?;
    let documents = declaration_tree::load(&editor, true).unwrap();
    let game = documents
        .iter()
        .find(|doc| doc.text.contains("score"))
        .unwrap();
    fs::write(&contract, &game.text)?;
    let invalid = project.run(&build);
    let failed = wire::report(&invalid, "build", [0, 0, 1]);
    assert!(failed.artifacts.is_empty());
    assert!(
        failed
            .diagnostics
            .iter()
            .any(|d| d.code == "KG_INPUT" && d.message.contains("game.contract")),
        "{failed:?}"
    );
    Ok(())
}
