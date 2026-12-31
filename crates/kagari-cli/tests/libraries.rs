//! A compiler unit can serve a new root after all upstream sources disappear.

use crate::{support::Project, ui::wire};
use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

fn compile(project: &Project, args: &[&str]) -> Vec<wire::Artifact> {
    let result = project.run(&[&["compile"][..], args, &["--message-format=json"]].concat());
    assert!(result.status.success(), "{args:?} {result:?}");
    wire::report(&result, "build", [1, 0, 0]).artifacts
}

fn reject(project: &Project, args: &[&str], reason: &str) {
    let result = project.run(&[&["compile"][..], args].concat());
    assert_eq!(result.status.code(), Some(1), "{args:?} {result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(reason),
        "{args:?} {result:?}"
    );
}

fn execute(project: &Project, artifact: &wire::Artifact, expected: &[u8]) {
    let mut args = vec!["run", artifact.path.as_str()];
    for dependency in &artifact.dependencies {
        args.extend(["--dep", dependency.as_str()]);
    }
    let result = project.run(&args);
    assert!(result.status.success(), "{args:?} {result:?}");
    assert_eq!(result.stdout, expected);
}

#[test]
fn library_units_close_private_templates_after_source_removal() {
    const RULES: &str = include_str!("../../kagari-compiler/tests/fixtures/library-unit.kgr");
    const EXPECTED: &[u8] = b"Award { player: Player { id: 7 }, points: 42 } same=true\n";
    let project = Project::new();
    project.write("rules.kgr", RULES);
    let build_rules = [
        "rules.kgr",
        "--kind=lib",
        "--emit=unit,dep-info",
        "--out-dir=rules",
        "--incremental=producer",
    ];
    let output = compile(&project, &build_rules);
    let unit = output.iter().find(|a| a.kind == "unit").unwrap();
    assert!(Path::new(&unit.path).ends_with("rules/unit.kmeta"));
    let [body] = unit.dependencies.as_slice() else {
        panic!("{unit:?}")
    };
    assert!(Path::new(body).ends_with("rules/unit.kimpl"));
    let body = &project.0.join(body);
    let meta = &project.0.join(&unit.path);
    let original = fs::read(body).unwrap();
    let metadata = fs::read(meta).unwrap();
    assert!(!original.windows(RULES.len()).any(|w| w == RULES.as_bytes()));
    let metadata_only = compile(
        &project,
        &[
            "rules.kgr",
            "--kind=lib",
            "--emit=metadata",
            "-o",
            "summary.kmeta",
        ],
    );
    assert_eq!(metadata_only[0].kind, "metadata");
    assert!(metadata_only[0].dependencies.is_empty());
    assert!(fs::read(project.0.join("summary.kmeta")).unwrap() == metadata);
    fs::remove_file(body).unwrap();
    compile(&project, &build_rules);
    assert!(fs::read(body).unwrap() == original);
    project.write("rules.kgr", &RULES.replace("= 7;", "= 8;"));
    compile(&project, &build_rules);
    fs::remove_file(project.0.join("rules.kgr")).unwrap();
    let revised = fs::read(meta).unwrap();
    let replacement = fs::read(body).unwrap();
    fs::write(meta, &metadata).unwrap();

    project.write("combat.kgr", include_str!("fixtures/units/combat.kgr"));
    let combat = [
        "combat.kgr",
        "--kind=lib",
        "--extern=formula=rules",
        "--out-dir=combat",
    ];
    reject(&project, &combat, "mismatched pair");
    fs::remove_file(body).unwrap();
    reject(&project, &combat, "unit.kimpl");
    fs::write(body, &original).unwrap();
    compile(&project, &combat);
    fs::remove_file(project.0.join("combat.kgr")).unwrap();

    // Only this root knows Player. Both private Claim<Player>::grant
    // and the derived Award<Player> methods must specialize from units.
    let source = include_str!("fixtures/units/server.kgr");
    project.write("server.kgr", source);
    let base = ["server.kgr", "--extern=combat=combat", "--out-dir=out"];
    reject(&project, &base, "missing required library unit rules");
    let server = [
        base.as_slice(),
        &[
            "--dep-unit=rules",
            "--emit=kbc,dep-info",
            "--incremental=consumer",
        ],
    ]
    .concat();
    let results = compile(
        &project,
        &[server.as_slice(), &["--verify-export"]].concat(),
    );
    let package = results.iter().find(|a| a.kind == "kbc").unwrap();
    assert_eq!(package.dependencies.len(), 2, "{package:?}");
    let deps = fs::read_to_string(project.0.join("out/server.d"))
        .unwrap()
        .replace('\\', "/");
    for input in [
        "combat/unit.kmeta",
        "combat/unit.kimpl",
        "rules/unit.kmeta",
        "rules/unit.kimpl",
        "server.kgr",
    ] {
        assert!(deps.contains(input), "{deps}");
    }
    assert!(!deps.contains("rules.kgr") && !deps.contains("combat.kgr"));
    execute(&project, package, EXPECTED);

    // The imported type must still reject identity even though every
    // field would also be valid in an ordinary immutable struct.
    project.write(
        "identity.kgr",
        &source.replace("val same =", "val same = award === award &&"),
    );
    reject(
        &project,
        &["identity.kgr", "--extern=combat=combat", "--dep-unit=rules"],
        "binary operator `===` expects statically known object types",
    );

    // Relocation and dropping --verify-export must reuse code but rebind dep-info.
    let cache = fs::read_dir(project.0.join("consumer/kagari/standalone"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let marker = SystemTime::UNIX_EPOCH + Duration::from_secs(1_200_000_000);
    fs::File::options()
        .write(true)
        .open(&cache)
        .unwrap()
        .set_modified(marker)
        .unwrap();
    fs::rename(project.0.join("combat"), project.0.join("moved")).unwrap();
    let replay = compile(
        &project,
        &[
            "server.kgr",
            "--extern=combat=moved",
            "--out-dir=copy",
            "--dep-unit=rules",
            "--emit=kbc,dep-info",
            "--incremental=consumer",
        ],
    );
    assert_eq!(fs::metadata(&cache).unwrap().modified().unwrap(), marker);
    let new_deps = fs::read_to_string(project.0.join("copy/server.d"))
        .unwrap()
        .replace('\\', "/");
    assert!(
        new_deps.contains("moved/unit.kimpl") && !new_deps.contains("combat/unit.kmeta"),
        "{new_deps}"
    );
    let copy = replay.iter().find(|a| a.kind == "kbc").unwrap();
    assert_eq!(copy.dependencies.len(), 2);
    assert!(
        copy.dependencies
            .iter()
            .zip(&package.dependencies)
            .all(|(a, b)| Path::new(a).file_name() == Path::new(b).file_name())
    );
    assert!(
        copy.dependencies
            .iter()
            .all(|path| Path::new(path).parent().unwrap().ends_with("copy"))
    );
    execute(&project, copy, EXPECTED);
    fs::rename(project.0.join("moved"), project.0.join("combat")).unwrap();
    fs::write(&cache, b"partial").unwrap();
    compile(&project, &server);
    assert!(fs::metadata(&cache).unwrap().len() > 7);
    reject(
        &project,
        &[server.as_slice(), &["--overflow-checks=off"]].concat(),
        "incompatible compiler options",
    );

    project.write("second.kgr", include_str!("fixtures/units/second.kgr"));
    reject(
        &project,
        &["second.kgr", "--extern=combat=combat", "--dep-unit=rules"],
        "unknown name `rules::calculate`",
    );
    let app = compile(
        &project,
        &[
            "second.kgr",
            "--kind=app",
            "--extern=rules=rules",
            "--out-dir=out",
        ],
    );
    assert_eq!(app.len(), 1);
    assert!(app[0].dependencies.is_empty());
    execute(&project, &app[0], b"double=3.5\n");

    project.write("hidden.kgr", include_str!("fixtures/units/hidden.kgr"));
    reject(
        &project,
        &["hidden.kgr", "--extern=rules=rules"],
        "unknown name `rules::adjust`",
    );
    fs::write(
        body,
        fs::read(project.0.join(&package.dependencies[0])).unwrap(),
    )
    .unwrap();
    reject(
        &project,
        &server,
        "expected compiler implementation records",
    );
    fs::write(meta, revised).unwrap();
    fs::write(body, replacement).unwrap();
    reject(
        &project,
        &server,
        "incompatible selection of library unit rules",
    );
    execute(&project, package, EXPECTED);
}
