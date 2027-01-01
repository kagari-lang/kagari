use crate::{
    CliError,
    args::{JitMode, ProjectAction, ProjectArgs},
    checking,
    compact::runtime_engine,
    progress::{Operation, Request},
    project::{Acquisition, CaptureMode, build_roots, locate},
    report::{Report, product::Product},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{ArtifactKind, CompactArtifact};
use kagari_lint::policy::Policy;
use std::{
    collections::BTreeSet,
    fs, iter,
    path::{Path, PathBuf},
    process,
    time::{SystemTime, UNIX_EPOCH},
};

fn run_from(
    action: ProjectAction,
    args: ProjectArgs,
    jit: JitMode,
    cwd: &Path,
) -> Result<Vec<Product>, CliError> {
    let mut report = Report::new("build");
    super::run_from(
        action,
        args,
        jit,
        cwd,
        &Request::new(Operation::Build(Default::default()), Default::default()),
        &mut report,
    )?;
    assert_eq!(report.summary.failed, 0);
    Ok(report.products)
}

fn project_report(args: &ProjectArgs, cwd: &Path, policy: Option<&Policy>) -> Report {
    checking::project_report(
        args,
        cwd,
        policy,
        &Request::new(Operation::Check, Default::default()),
    )
}

pub(super) fn fixture() -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/cli-projects")
        .join(format!(
            "{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    for (name, text) in [
        (
            "Kagari.toml",
            "[workspace]\nmembers = ['app', 'tool']\ndefault-members = ['app']",
        ),
        (
            "app/Kagari.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\nrules = { path = '../rules' }",
        ),
        (
            "app/src/lib.kgr",
            "pub fn answer() -> i32 { rules::value() }\nfn main() -> i32 { answer() }",
        ),
        (
            "rules/Kagari.toml",
            "[package]\nname = 'rules'\nversion = '1.0.0'",
        ),
        ("rules/src/lib.kgr", "pub fn value() -> i32 { 42 }"),
        (
            "tool/Kagari.toml",
            "[package]\nname = 'tool'\nversion = '1.0.0'",
        ),
        ("tool/src/lib.kgr", "pub fn tool() -> i32 { true }"),
    ] {
        let path = directory.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    directory.canonicalize().unwrap()
}

fn artifacts(directory: &Path) -> BTreeSet<PathBuf> {
    fs::read_dir(directory.join("target/kagari/dev/deps"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

fn load_product(product: &Product, cancel: &CancellationToken) -> CompactArtifact {
    let files: Vec<_> = product
        .dependencies
        .iter()
        .map(|(_, path)| fs::read(path).unwrap())
        .collect();
    let packages: Vec<_> = files.iter().map(Vec::as_slice).collect();
    CompactArtifact::from_bytes_with_dependencies(
        &fs::read(&product.path).unwrap(),
        &packages,
        cancel,
    )
    .unwrap()
}

fn product_files(products: &[Product]) -> BTreeSet<PathBuf> {
    products
        .iter()
        .flat_map(|product| {
            iter::once(product.path.clone())
                .chain(product.dependencies.iter().map(|(_, path)| path.clone()))
        })
        .collect()
}

#[test]
fn project_builds_select_roots_and_store_independent_artifacts() {
    let directory = fixture();
    // The unselected tool's bad body is irrelevant to this check.
    assert_eq!(
        project_report(&Default::default(), &directory, None)
            .summary
            .succeeded,
        1
    );
    let lock = fs::read(directory.join("Kagari.lock")).unwrap();
    run_from(
        ProjectAction::Run,
        Default::default(),
        JitMode::Off,
        &directory,
    )
    .unwrap();
    assert_eq!(fs::read(directory.join("Kagari.lock")).unwrap(), lock);
    let initial = artifacts(&directory);
    assert_eq!(initial.len(), 2, "run publishes the app and rules");
    let all = ProjectArgs {
        workspace: true,
        ..Default::default()
    };
    let error = run_from(ProjectAction::Run, all.clone(), JitMode::Off, &directory).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains("exactly one"));
    let app = ProjectAction::Build(ArtifactKind::Application);
    let error = run_from(
        app,
        ProjectArgs {
            output: Some(directory.join("shared.kapp")),
            ..all.clone()
        },
        JitMode::Off,
        &directory,
    )
    .unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains("exactly one"));
    assert_eq!(fs::read(directory.join("Kagari.lock")).unwrap(), lock);
    let tool = ProjectArgs {
        packages: vec!["tool".into()],
        ..Default::default()
    };
    let report = project_report(&tool, &directory, None);
    assert_eq!(report.summary.failed, 1);
    assert!(report.has_diagnostic("E0229", "return type mismatch"));
    fs::write(
        directory.join("tool/src/lib.kgr"),
        "pub fn tool() -> i32 { 19 }",
    )
    .unwrap();
    let mut report = Report::new("build");
    super::run_from(
        app,
        tool,
        JitMode::Off,
        &directory,
        &Request::new(Operation::Build(Default::default()), Default::default()),
        &mut report,
    )
    .unwrap();
    assert_eq!(report.summary.failed, 1);
    assert!(report.has_diagnostic("KG_BUILD", "entry"));
    assert_eq!(artifacts(&directory), initial);
    let build = ProjectAction::Build(ArtifactKind::Package);
    let products = run_from(build, all, JitMode::Off, &directory).unwrap();
    assert!(!directory.join("target/kagari/declarations").exists());
    let previous = artifacts(&directory);
    assert_eq!(
        products.len(),
        3,
        "each selected root has a separate program"
    );
    assert_eq!(previous, product_files(&products));
    let cancel = Default::default();
    let engine = runtime_engine(&cancel).unwrap();
    let mut roots = BTreeSet::new();
    for product in &products {
        let artifact = load_product(product, &cancel);
        let executable = artifact.program().program();
        assert!(roots.insert(executable.modules[executable.root.index()].identity.clone()));
        let (verified, _) = artifact.into_parts();
        let program = engine.link(verified, &cancel).unwrap();
        let entries = ["answer", "tool", "value"]
            .into_iter()
            .filter_map(|entry| {
                program
                    .bind::<(), i32>(entry)
                    .ok()
                    .map(|handle| (entry, handle))
            })
            .collect::<Vec<_>>();
        let Ok([(entry, handle)]) = <[_; 1]>::try_from(entries) else {
            panic!("dependency exports must not leak into the selected root");
        };
        let expected = if entry == "tool" { 19 } else { 42 };
        let mut actor = program.runtime(Default::default());
        assert_eq!(
            actor.call_with_cancel(handle, (), &cancel).unwrap(),
            expected
        );
    }
    run_from(
        ProjectAction::Run,
        Default::default(),
        JitMode::Off,
        &directory.join("app/src"),
    )
    .unwrap();
    assert_eq!(
        artifacts(&directory),
        previous,
        "an unchanged run shares the build products"
    );
    // A local body edit is permitted by the unchanged shared lock. The run
    // must publish the new dependency and its dependent root.
    fs::write(
        directory.join("rules/src/lib.kgr"),
        "pub fn value() -> i32 { 43 }",
    )
    .unwrap();
    run_from(
        ProjectAction::Run,
        ProjectArgs {
            locked: true,
            offline: true,
            ..Default::default()
        },
        JitMode::Off,
        &directory.join("app/src"),
    )
    .unwrap();
    assert_eq!(fs::read(directory.join("Kagari.lock")).unwrap(), lock);
    let after_run = artifacts(&directory);
    assert_eq!(after_run.difference(&previous).count(), 2);
    // A narrower approved input root does not change the lock's workspace-relative locators.
    let edited = run_from(
        build,
        ProjectArgs {
            input_root: Some(directory.clone()),
            locked: true,
            offline: true,
            ..Default::default()
        },
        JitMode::Off,
        &directory.join("app/src"),
    )
    .unwrap();
    let current = artifacts(&directory);
    assert_eq!(current, after_run);
    assert_eq!(
        current,
        previous.union(&product_files(&edited)).cloned().collect()
    );
    let [product] = edited.as_slice() else {
        panic!("expected a single selected root")
    };
    assert_eq!(product.name, "app");
    let [(dependency, path)] = product.dependencies.as_slice() else {
        panic!("expected one rules dependency")
    };
    assert_eq!(dependency, "rules");
    assert!(
        !previous.contains(path),
        "the edited rules body needs its own product"
    );
    let artifact = load_product(product, &cancel);
    let (verified, _) = artifact.into_parts();
    let program = engine.link(verified, &cancel).unwrap();
    let answer = program.bind::<(), i32>("answer").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call_with_cancel(answer, (), &cancel).unwrap(), 43);
    assert!(!directory.join("app/Kagari.lock").exists());
    assert!(!directory.join("app/src/target").exists());

    // The same acquisition supplies both entry points. Each application
    // must also be runnable without any of the managed package files.
    fs::write(directory.join("tool/Kagari.toml"),
        "[package]\nname = 'tool'\nversion = '1.0.0'\n[dependencies]\nrules = { path = '../rules' }").unwrap();
    fs::write(
        directory.join("tool/src/lib.kgr"),
        "fn main() -> i32 { rules::value() + 1 }",
    )
    .unwrap();
    let selected = ProjectArgs {
        packages: vec!["app".into(), "tool".into()],
        incremental: Some(false),
        ..Default::default()
    };
    let apps = run_from(app, selected, JitMode::Off, &directory).unwrap();
    assert_eq!(apps.len(), 2);
    for (product, (name, expected)) in apps.iter().zip([("app", 43), ("tool", 44)]) {
        assert_eq!(product.name, name);
        assert!(product.dependencies.is_empty());
        let image =
            CompactArtifact::from_bytes(&fs::read(&product.path).unwrap(), &cancel).unwrap();
        let program = engine.link(image.into_parts().0, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(expected)
        );
    }
}

#[test]
fn project_discovery_bounds_and_locked_failures_precede_compilation() {
    let directory = fixture();
    let args = ProjectArgs {
        locked: true,
        ..Default::default()
    };
    let report = project_report(&args, &directory, None);
    assert_eq!(report.summary.incomplete, 1);
    assert!(report.has_diagnostic("KG_INPUT", "existing lock"));
    assert!(!directory.join("Kagari.lock").exists());
    assert!(!directory.join("target").exists());
    let args = ProjectArgs {
        manifest: Some(directory.join("app/Kagari.toml")),
        input_root: Some(directory.clone()),
        ..Default::default()
    };
    let (input, invoking) = locate(&args, Path::new(".")).unwrap();
    assert_eq!(input.root(), directory);
    assert_eq!(invoking, "app");
    let outside = ProjectArgs {
        input_root: Some(directory.join("tool")),
        ..args.clone()
    };
    assert!(
        locate(&outside, Path::new("."))
            .unwrap_err()
            .to_string()
            .contains("outside --input-root")
    );
    let unknown = ProjectArgs {
        packages: vec!["missing".into()],
        ..args
    };
    assert!(
        run_from(
            ProjectAction::Build(ArtifactKind::Package),
            unknown,
            JitMode::Off,
            &directory
        )
        .unwrap_err()
        .to_string()
        .contains("unknown workspace package")
    );
    assert!(!directory.join("Kagari.lock").exists());
}

#[test]
fn check_reports_independent_roots_and_preserves_lock_on_partial_acquisition() {
    let directory = fixture();
    let all = ProjectArgs {
        workspace: true,
        ..Default::default()
    };
    fs::write(directory.join("app/src/lib.kgr"), "mod hidden; fn broken(").unwrap();
    let report = project_report(&all, &directory, None);
    assert_eq!(report.summary.incomplete, 1);
    assert_eq!(
        report.summary.failed, 1,
        "tool's type error is still checked"
    );
    assert_eq!(
        report.summary.succeeded, 1,
        "independent rules root is checked"
    );
    assert!(!directory.join("Kagari.lock").exists());
    fs::write(
        directory.join("app/src/lib.kgr"),
        "pub fn answer() -> i32 { rules::value() }",
    )
    .unwrap();
    let report = project_report(&all, &directory, None);
    assert_eq!(report.summary.incomplete, 0);
    assert_eq!(report.summary.failed, 1);
    let lock = fs::read(directory.join("Kagari.lock")).unwrap();
    fs::remove_file(directory.join("app/src/lib.kgr")).unwrap();
    let report = project_report(&all, &directory, None);
    assert_eq!(report.summary.incomplete, 1);
    assert_eq!(report.summary.failed, 1);
    assert_eq!(report.summary.succeeded, 1);
    assert_eq!(fs::read(directory.join("Kagari.lock")).unwrap(), lock);
}

#[test]
fn cancellation_after_admission_stops_the_remaining_roots() {
    let directory = fixture();
    let args = ProjectArgs {
        workspace: true,
        ..Default::default()
    };
    let request = Request::new(Operation::Build(Default::default()), Default::default());
    let acquired = Acquisition::load(&args, &directory, &request, CaptureMode::Check).unwrap();
    let mut report = Report::new("build");
    let mut admitted = Vec::new();
    let roots = acquired
        .project
        .roots
        .values()
        .map(|capture| capture.program.as_ref().unwrap());
    build_roots(roots, &request, &mut report, |_, inputs| {
        admitted.push(inputs.root().family.name().to_owned());
        request.cancel.cancel();
        Err(CliError::message(1, "cancelled during compilation"))
    });
    assert_eq!(admitted, ["app"]);
    assert_eq!(report.summary.incomplete, 2);
    assert_eq!(report.summary.failed, 1);
    assert_eq!(report.summary.succeeded, 0);
    assert!(report.products.is_empty());
    assert!(report.has_diagnostic("KG_BUILD", "cancelled during compilation"));
}
