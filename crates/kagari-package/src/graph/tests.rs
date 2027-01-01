use crate::test_support as support;

use crate::{
    error::PackageError,
    filesystem::FilesystemSources,
    graph::{GraphLimits, ResolvedGraph, resolve_local_sources},
    host::HostSourcePackage,
    identity::PackageFamily,
    input::InputTree,
    lock::{Lockfile, ResolutionOptions},
    manifest::DependencySource,
    modules::{ModuleLimits, SourceInput, SourceText, VirtualSources},
    project::{ProjectDiscovery, ProjectInputs, ProjectOptions},
    workspace::{MemberSelection, WorkspaceInputs, WorkspaceLimits},
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source_database::SourceDatabase;
use std::{cell::Cell, collections::BTreeMap, fs, sync::Arc};
use support::{link_directory, scratch};

fn workspace(input: &VirtualSources) -> WorkspaceInputs {
    WorkspaceInputs::load(
        input,
        "",
        WorkspaceLimits::default(),
        Default::default(),
        &CancellationToken::default(),
    )
    .unwrap()
}

fn local_sources(shared_body: &str) -> VirtualSources {
    support::sources(&[
        ("Kagari.toml", "[workspace]\nmembers = ['game', 'tool']"),
        (
            "game/Kagari.toml",
            "[package]\nname = 'game'\nversion = '1.0.0'\n[dependencies]\nshared = { path = '../shared', version = '1' }",
        ),
        ("game/src/lib.kgr", "pub fn run() {}"),
        (
            "tool/Kagari.toml",
            "[package]\nname = 'tool'\nversion = '1.0.0'",
        ),
        ("tool/src/lib.kgr", "invalid syntax in unrelated root"),
        (
            "shared/Kagari.toml",
            "[package]\nname = 'shared'\nversion = '1.0.0'",
        ),
        ("shared/src/lib.kgr", shared_body),
    ])
}

fn resolve(
    input: &VirtualSources,
    hosts: &BTreeMap<String, Arc<HostSourcePackage>>,
    previous: Option<&Lockfile>,
    options: ResolutionOptions,
) -> ResolvedGraph {
    ResolvedGraph::resolve(
        input,
        &workspace(input),
        hosts,
        previous,
        options,
        GraphLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap()
}

#[test]
fn local_resolution_preserves_host_requirements_without_granting_a_selection() {
    let input = support::sources(&[
        (
            "Kagari.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\nshared = { path = 'shared', version = '1' }\ngame = { package = 'game-api', host = 'game-id' }",
        ),
        (
            "shared/Kagari.toml",
            "[package]\nname = 'shared'\nversion = '1.0.0'",
        ),
    ]);
    let workspace = workspace(&input);
    let cancel = CancellationToken::default();
    let packages =
        resolve_local_sources(&input, &workspace, GraphLimits::default(), &cancel).unwrap();
    let app = packages
        .values()
        .find(|package| package.manifest().name == "app")
        .unwrap();
    assert_eq!(app.dependencies().len(), 1);
    let shared = &app.dependencies()["shared"];
    assert_eq!(packages[shared].manifest().name, "shared");
    assert_eq!(packages[shared].selection(), shared);
    let bindings: Vec<_> = app.package_dependencies().collect();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].name, "shared");
    assert_eq!(bindings[0].target, shared.family.package_id());
    assert_eq!(app.manifest().dependencies["game"].package, "game-api");
    assert!(matches!(
        &app.manifest().dependencies["game"].source,
        DependencySource::Host(key) if key == "game-id"
    ));
    let strict = ResolvedGraph::resolve(
        &input,
        &workspace,
        &BTreeMap::new(),
        None,
        ResolutionOptions::default(),
        GraphLimits::default(),
        &cancel,
    );
    assert!(
        strict
            .unwrap_err()
            .to_string()
            .contains("host input game-id is unavailable")
    );
}

fn host(source_id: &str, version: &str, revision: &str, body: &str) -> Arc<HostSourcePackage> {
    Arc::new(
        HostSourcePackage::new(
            PackageFamily::host(source_id, "rules").unwrap(),
            revision,
            &format!("[package]\nname = 'rules'\nversion = '{version}'"),
            support::sources(&[("src/lib.kgr", body)]),
            &CancellationToken::default(),
        )
        .unwrap(),
    )
}

fn host_user(requirement: &str) -> VirtualSources {
    host_user_version(requirement, "1.0.0")
}

fn host_user_version(requirement: &str, version: &str) -> VirtualSources {
    support::sources(&[
        (
            "Kagari.toml",
            &format!(
                "[package]\nname = 'app'\nversion = '{version}'\n[dependencies]\nrules = {{ host = 'rules', version = '{requirement}' }}"
            ),
        ),
        ("src/lib.kgr", "pub fn run() {}"),
    ])
}

#[test]
fn whole_workspace_locks_all_members_but_capture_reads_only_the_declared_package_closure() {
    let source_id = "virtual/whole-workspace";
    let sources = local_sources("pub fn count() -> i32 { 1 }")
        .with_source_id(source_id)
        .unwrap();
    let graph = resolve(
        &sources,
        &BTreeMap::new(),
        None,
        ResolutionOptions::default(),
    );
    assert_eq!(graph.members().len(), 3);
    assert_eq!(graph.packages().len(), 3);
    let cancel = CancellationToken::default();
    let lock = Lockfile::from_graph(&graph);
    let encoded = lock.encode().unwrap();
    assert!(!encoded.contains(source_id));
    assert_eq!(
        Lockfile::parse("Kagari.lock", &encoded, &cancel).unwrap(),
        lock
    );
    let captured = graph
        .capture(
            &sources,
            &graph.members()["game"],
            ModuleLimits::default(),
            &cancel,
        )
        .unwrap();
    assert_eq!(captured.packages().len(), 2);
    assert!(
        captured
            .packages()
            .keys()
            .any(|selection| selection.family.name() == "shared")
    );
    assert!(
        graph
            .capture(
                &sources,
                &graph.members()["tool"],
                ModuleLimits::default(),
                &cancel
            )
            .is_err()
    );
}

#[test]
fn local_body_edits_change_snapshots_without_changing_the_lock_or_retained_inputs() {
    let sources = local_sources("pub fn count() -> i32 { 1 }");
    let graph = resolve(
        &sources,
        &BTreeMap::new(),
        None,
        ResolutionOptions::default(),
    );
    let cancel = CancellationToken::default();
    let before = graph
        .capture(
            &sources,
            &graph.members()["game"],
            ModuleLimits::default(),
            &cancel,
        )
        .unwrap();
    let lock = Lockfile::from_graph(&graph);
    let edited = local_sources("pub fn count() -> i32 { 2 }");
    let updated = resolve(
        &edited,
        &BTreeMap::new(),
        Some(&lock),
        ResolutionOptions {
            locked: true,
            offline: true,
        },
    );
    assert_eq!(Lockfile::from_graph(&updated), lock);
    assert_eq!(updated.members(), graph.members());
    let after = updated
        .capture(
            &edited,
            &updated.members()["game"],
            ModuleLimits::default(),
            &cancel,
        )
        .unwrap();
    assert_ne!(before.fingerprint(), after.fingerprint());
    let old_shared = before
        .packages()
        .iter()
        .find(|(selection, _)| selection.family.name() == "shared")
        .unwrap()
        .1;
    assert!(
        old_shared.tree().files["shared/src/lib.kgr"]
            .text
            .contains("{ 1 }")
    );
}

#[test]
fn graph_rejects_dependency_cycles_name_version_mismatch_and_resource_exhaustion() {
    let cancel = CancellationToken::default();
    for (dependency, expected) in [
        ("app = { path = '.' }", "cycle"),
        ("different = { path = '.' }", "package/version"),
        ("app = { path = '.', version = '2' }", "package/version"),
    ] {
        let sources = support::sources(&[(
            "Kagari.toml",
            &format!("[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\n{dependency}"),
        )]);
        let error = ResolvedGraph::resolve(
            &sources,
            &workspace(&sources),
            &BTreeMap::new(),
            None,
            ResolutionOptions::default(),
            GraphLimits::default(),
            &cancel,
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    let sources = local_sources("");
    for limits in [
        GraphLimits {
            max_packages: 1,
            ..GraphLimits::default()
        },
        GraphLimits {
            max_edges: 0,
            ..GraphLimits::default()
        },
    ] {
        assert!(
            ResolvedGraph::resolve(
                &sources,
                &workspace(&sources),
                &BTreeMap::new(),
                None,
                ResolutionOptions::default(),
                limits,
                &cancel
            )
            .unwrap_err()
            .to_string()
            .contains("limit")
        );
    }
}

#[test]
fn valid_host_lock_is_preserved_and_unavailable_exact_revisions_do_not_silently_upgrade() {
    let sources = host_user("*");
    let old = host(
        "example/rules",
        "1.0.0",
        "rev1",
        "pub fn value() -> i32 { 1 }",
    );
    let new = host(
        "example/rules",
        "2.0.0",
        "rev2",
        "pub fn value() -> i32 { 2 }",
    );
    let original = resolve(
        &sources,
        &[("rules".into(), old.clone())].into(),
        None,
        ResolutionOptions::default(),
    );
    let lock = Lockfile::from_graph(&original);
    let catalog = [
        ("rules".into(), new.clone()),
        ("retained-rev1".into(), old.clone()),
    ]
    .into();
    let preserved = resolve(
        &sources,
        &catalog,
        Some(&lock),
        ResolutionOptions::default(),
    );
    assert_eq!(Lockfile::from_graph(&preserved), lock);
    let local_version_change = host_user_version("*", "1.1.0");
    let updated_root = resolve(
        &local_version_change,
        &catalog,
        Some(&lock),
        ResolutionOptions::default(),
    );
    assert!(updated_root.packages().contains_key(old.selection()));
    assert!(!updated_root.packages().contains_key(new.selection()));
    let unavailable = [("rules".into(), new.clone())].into();
    let error = ResolvedGraph::resolve(
        &sources,
        &workspace(&sources),
        &unavailable,
        Some(&lock),
        ResolutionOptions::default(),
        GraphLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("locked host input is unavailable"),
        "{error}"
    );
    let changed_requirement = host_user("2");
    let changed = resolve(
        &changed_requirement,
        &catalog,
        Some(&lock),
        ResolutionOptions {
            offline: true,
            locked: false,
        },
    );
    assert!(changed.packages().contains_key(new.selection()));
    assert!(!changed.packages().contains_key(old.selection()));
    let error = ResolvedGraph::resolve(
        &changed_requirement,
        &workspace(&changed_requirement),
        &catalog,
        Some(&lock),
        ResolutionOptions {
            locked: true,
            offline: false,
        },
        GraphLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("unchanged whole-workspace lock"),
        "{error}"
    );
}

#[test]
fn immutable_host_revision_integrity_is_checked_against_catalog_and_lock() {
    let sources = host_user("1");
    let original = host(
        "example/rules",
        "1.0.0",
        "rev1",
        "pub fn value() -> i32 { 1 }",
    );
    let corrupt = host(
        "example/rules",
        "1.0.0",
        "rev1",
        "pub fn value() -> i32 { 2 }",
    );
    let graph = resolve(
        &sources,
        &[("rules".into(), original.clone())].into(),
        None,
        ResolutionOptions::default(),
    );
    let lock = Lockfile::from_graph(&graph);
    let cancel = CancellationToken::default();
    let mut database = SourceDatabase::default();
    let capture = |graph: &ResolvedGraph, database: &mut SourceDatabase| {
        graph
            .capture(
                &sources,
                &graph.members()[""],
                ModuleLimits::default(),
                &cancel,
            )
            .unwrap()
            .source_snapshot(database, &cancel)
            .unwrap()
    };
    let before = capture(&graph, &mut database);
    let rereleased = host(
        "example/rules",
        "1.0.0",
        "rev2",
        "pub fn value() -> i32 { 1 }",
    );
    let replacement = resolve(
        &sources,
        &[("rules".into(), rereleased)].into(),
        None,
        ResolutionOptions::default(),
    );
    let after = capture(&replacement, &mut database);
    let owner = original.selection().family.package_id();
    let old_scope = before.packages().scope(&owner).unwrap();
    let new_scope = after.packages().scope(&owner).unwrap();
    assert_ne!(
        old_scope.selection_fingerprint.unwrap(),
        new_scope.selection_fingerprint.unwrap()
    );
    assert_ne!(before.revision(), after.revision());
    for file in before.files() {
        assert_eq!(after.file(file.id()).unwrap().revision(), file.revision());
    }
    assert_eq!(
        Lockfile::parse("lock", &lock.encode().unwrap(), &cancel).unwrap(),
        lock
    );
    for (catalog, previous) in [
        ([("rules".into(), corrupt.clone())].into(), Some(&lock)),
        (
            [("rules".into(), original), ("duplicate".into(), corrupt)].into(),
            None,
        ),
    ] {
        let error = ResolvedGraph::resolve(
            &sources,
            &workspace(&sources),
            &catalog,
            previous,
            ResolutionOptions::default(),
            GraphLimits::default(),
            &cancel,
        )
        .unwrap_err();
        assert!(error.to_string().contains("content"), "{error}");
    }
}

#[test]
fn disjoint_programs_can_select_different_revisions_but_one_program_cannot() {
    let sources = support::sources(&[
        ("Kagari.toml", "[workspace]\nmembers = ['a', 'b']"),
        (
            "a/Kagari.toml",
            "[package]\nname = 'a'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'old' }",
        ),
        (
            "b/Kagari.toml",
            "[package]\nname = 'b'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'new' }",
        ),
        ("a/src/lib.kgr", "pub fn run() {}"),
        ("b/src/lib.kgr", "pub fn run() {}"),
    ]);
    let old = host(
        "example/rules",
        "1.0.0",
        "rev1",
        "pub fn value() -> i32 { 1 }",
    );
    let new = host(
        "example/rules",
        "2.0.0",
        "rev2",
        "pub fn value() -> i32 { 2 }",
    );
    let hosts = [("old".into(), old), ("new".into(), new)].into();
    let graph = resolve(&sources, &hosts, None, ResolutionOptions::default());
    let cancel = CancellationToken::default();
    for root in graph.members().values() {
        assert_eq!(
            graph
                .capture(&sources, root, ModuleLimits::default(), &cancel)
                .unwrap()
                .packages()
                .len(),
            2
        );
    }
    let combined = support::sources(&[(
        "Kagari.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\none = { package = 'rules', host = 'old' }\ntwo = { package = 'rules', host = 'new' }",
    )]);
    let error = ResolvedGraph::resolve(
        &combined,
        &workspace(&combined),
        &hosts,
        None,
        ResolutionOptions::default(),
        GraphLimits::default(),
        &cancel,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("conflicting selections"),
        "{error}"
    );
    assert!(
        error.to_string().contains("one (") && error.to_string().contains("two ("),
        "{error}"
    );
}

#[test]
fn dependency_alias_only_changes_invalidate_program_inputs() {
    let old = host(
        "example/rules",
        "1.0.0",
        "rev1",
        "pub fn value() -> i32 { 1 }",
    );
    let hosts = [("rules".into(), old)].into();
    let cancel = CancellationToken::default();
    let mut fingerprints = Vec::new();
    for alias in ["one", "two"] {
        let sources = support::sources(&[
            (
                "Kagari.toml",
                &format!(
                    "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\n{alias} = {{ package = 'rules', host = 'rules' }}"
                ),
            ),
            ("src/lib.kgr", "pub fn run() {}"),
        ]);
        let graph = resolve(&sources, &hosts, None, ResolutionOptions::default());
        fingerprints.push(
            graph
                .capture(
                    &sources,
                    &graph.members()[""],
                    ModuleLimits::default(),
                    &cancel,
                )
                .unwrap()
                .fingerprint()
                .to_owned(),
        );
    }
    assert_ne!(fingerprints[0], fingerprints[1]);
}

#[test]
fn lock_publication_is_atomic_policy_checked_and_cancellation_preserves_the_previous_file() {
    let root = scratch();
    let disk = FilesystemSources::new(&root).unwrap();
    let sources = local_sources("");
    let graph = resolve(
        &sources,
        &BTreeMap::new(),
        None,
        ResolutionOptions::default(),
    );
    let lock = Lockfile::from_graph(&graph);
    let cancel = CancellationToken::default();
    assert!(
        lock.publish(
            &disk,
            "",
            ResolutionOptions {
                locked: true,
                offline: false
            },
            &cancel
        )
        .is_err()
    );
    assert!(!root.join("Kagari.lock").exists());
    assert!(
        lock.publish(
            &disk,
            "",
            ResolutionOptions {
                locked: false,
                offline: true
            },
            &cancel
        )
        .unwrap()
    );
    let before = fs::read(root.join("Kagari.lock")).unwrap();
    assert!(
        !lock
            .publish(
                &disk,
                "",
                ResolutionOptions {
                    locked: true,
                    offline: true
                },
                &cancel
            )
            .unwrap()
    );
    let standalone = host_user("1");
    let different = Lockfile::from_graph(&resolve(
        &standalone,
        &[("rules".into(), host("example/rules", "1.0.0", "rev1", ""))].into(),
        None,
        ResolutionOptions::default(),
    ));
    assert!(
        different
            .publish(
                &disk,
                "",
                ResolutionOptions {
                    locked: true,
                    offline: false
                },
                &cancel
            )
            .is_err()
    );
    assert_eq!(fs::read(root.join("Kagari.lock")).unwrap(), before);
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        different
            .publish(&disk, "", ResolutionOptions::default(), &cancelled)
            .is_err()
    );
    assert_eq!(fs::read(root.join("Kagari.lock")).unwrap(), before);
    assert!(
        different
            .publish(&disk, "", ResolutionOptions::default(), &cancel)
            .unwrap()
    );
    assert_eq!(
        Lockfile::load(&disk, "", &cancel).unwrap().unwrap(),
        different
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    let outside = scratch();
    fs::write(outside.join("Kagari.lock"), "outside sentinel").unwrap();
    link_directory(&outside, &root.join("outside")).unwrap();
    assert!(
        lock.publish(&disk, "outside", ResolutionOptions::default(), &cancel)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(outside.join("Kagari.lock")).unwrap(),
        "outside sentinel"
    );
}

#[test]
fn lock_decoder_rejects_duplicate_dangling_cyclic_and_inconsistent_graph_records() {
    let sources = local_sources("");
    let graph = resolve(
        &sources,
        &BTreeMap::new(),
        None,
        ResolutionOptions::default(),
    );
    let encoded = Lockfile::from_graph(&graph).encode().unwrap();
    let base: toml::Value = toml::from_str(&encoded).unwrap();
    let mut duplicate = base.clone();
    let packages = duplicate["packages"].as_array_mut().unwrap();
    packages.push(packages[0].clone());
    let mut dangling = base.clone();
    dangling["members"]["game"]["version"] = "99.0.0".into();
    let game_index = base["packages"]
        .as_array()
        .unwrap()
        .iter()
        .position(|package| package["selection"]["name"].as_str() == Some("game"))
        .unwrap();
    let mut cyclic = base.clone();
    cyclic["packages"][game_index]["dependencies"]["shared"]["package"] =
        cyclic["packages"][game_index]["selection"].clone();
    let mut inconsistent = base.clone();
    inconsistent["packages"][game_index]["dependencies"]["shared"]
        .as_table_mut()
        .unwrap()
        .insert("host_key".into(), "unapproved".into());
    let mut unknown = base.clone();
    unknown["packages"][game_index]["selection"]["source"]
        .as_table_mut()
        .unwrap()
        .insert("extra".into(), true.into());
    let mut mismatched_member = base.clone();
    let members = mismatched_member["members"].as_table_mut().unwrap();
    let game = members.remove("game").unwrap();
    members.insert("other".into(), game);
    let cancel = CancellationToken::default();
    for (value, expected) in [
        (duplicate, "duplicate"),
        (dangling, "dangling"),
        (cyclic, "cycle"),
        (inconsistent, "disagrees"),
        (unknown, "unknown field"),
        (mismatched_member, "member locator"),
    ] {
        let error =
            Lockfile::parse("Kagari.lock", &toml::to_string(&value).unwrap(), &cancel).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    for directory in ["/checkout/game", "game/../game", &"a".repeat(4097)] {
        let mut invalid_locator = base.clone();
        invalid_locator["packages"][game_index]["selection"]["source"]["directory"] =
            directory.into();
        let error = Lockfile::parse(
            "Kagari.lock",
            &toml::to_string(&invalid_locator).unwrap(),
            &cancel,
        )
        .unwrap_err();
        assert!(error.to_string().contains("package locator"), "{error}");
    }
    cancel.cancel();
    assert!(
        Lockfile::parse("Kagari.lock", &encoded, &cancel)
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
}

#[test]
fn diamond_dependencies_are_captured_once_and_same_named_other_sources_stay_distinct() {
    let sources = support::sources(&[
        (
            "Kagari.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\n[workspace]\n[dependencies]\nleft = { path = 'left' }\nright = { path = 'right' }",
        ),
        ("src/lib.kgr", "pub fn run() {}"),
        (
            "left/Kagari.toml",
            "[package]\nname = 'left'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'shared' }",
        ),
        ("left/src/lib.kgr", ""),
        (
            "right/Kagari.toml",
            "[package]\nname = 'right'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'shared' }\nother = { package = 'rules', host = 'independent' }",
        ),
        ("right/src/lib.kgr", ""),
    ]);
    let shared = host("example/shared", "1.0.0", "rev1", "");
    let independent = host("other/shared", "1.0.0", "rev1", "pub fn unique() {}");
    let catalog = [
        ("shared".into(), shared.clone()),
        ("independent".into(), independent.clone()),
    ]
    .into();
    let graph = resolve(&sources, &catalog, None, ResolutionOptions::default());
    let cancel = CancellationToken::default();
    let lock = Lockfile::from_graph(&graph);
    let previous = Lockfile::parse("Kagari.lock", &lock.encode().unwrap(), &cancel).unwrap();
    let graph = resolve(
        &sources,
        &catalog,
        Some(&previous),
        ResolutionOptions {
            locked: true,
            offline: true,
        },
    );
    assert_eq!(graph.packages().len(), 5);
    let captured = graph
        .capture(
            &sources,
            &graph.members()[""],
            ModuleLimits::default(),
            &cancel,
        )
        .unwrap();
    assert_eq!(captured.packages().len(), 5);
    assert!(captured.packages().contains_key(shared.selection()));
    assert!(captured.packages().contains_key(independent.selection()));
}

#[test]
fn relocated_checkout_keeps_lock_and_host_pin_but_changes_local_identity() {
    let root = scratch();
    let disk = FilesystemSources::new(&root).unwrap();
    let cancel = CancellationToken::default();
    for (path, text) in [
        (
            "app/Kagari.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\nshared = { path = '../shared' }",
        ),
        ("app/src/lib.kgr", "pub fn run() {}"),
        (
            "shared/Kagari.toml",
            "[package]\nname = 'shared'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'rules' }",
        ),
        ("shared/src/lib.kgr", ""),
    ] {
        let path = root.join("checkout").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let old = host("example/rules", "1.0.0", "rev1", "");
    let new = host("example/rules", "2.0.0", "rev2", "");
    let before = ProjectInputs::load(
        &disk,
        "checkout/app",
        &ProjectOptions {
            hosts: [("rules".into(), old.clone())].into(),
            ..ProjectOptions::default()
        },
        &cancel,
    )
    .unwrap();
    assert!(
        before
            .lockfile()
            .publish(&disk, "checkout/app", ResolutionOptions::default(), &cancel)
            .unwrap()
    );
    let encoded = fs::read_to_string(root.join("checkout/app/Kagari.lock")).unwrap();
    let lock: toml::Value = toml::from_str(&encoded).unwrap();
    let shared = lock["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["selection"]["name"].as_str() == Some("shared"))
        .unwrap();
    assert_eq!(
        shared["selection"]["source"]["directory"].as_str(),
        Some("../shared")
    );

    fs::create_dir(root.join("elsewhere")).unwrap();
    fs::rename(root.join("checkout"), root.join("elsewhere/renamed")).unwrap();
    let after = ProjectInputs::load(
        &disk,
        "elsewhere/renamed/app",
        &ProjectOptions {
            hosts: [("rules".into(), new), ("retained-rev1".into(), old.clone())].into(),
            resolution: ResolutionOptions {
                locked: true,
                offline: true,
            },
            ..ProjectOptions::default()
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(after.lockfile().encode().unwrap(), encoded);
    let after_root = &after.graph().members()[""];
    let shared = &after.graph().packages()[after_root].dependencies()["shared"];
    assert_eq!(
        &after.graph().packages()[shared].dependencies()["rules"],
        old.selection()
    );
    let before_root = &before.graph().members()[""];
    assert_ne!(
        after_root.family.package_id(),
        before_root.family.package_id()
    );
    assert_ne!(after_root.fingerprint(), before_root.fingerprint());
    assert_ne!(
        after.programs()[""].fingerprint(),
        before.programs()[""].fingerprint()
    );
}

// A Host with no stable-view guarantee can observe a new child between
// selected roots. The default provider contract must keep both probes.
struct Changing<'a> {
    input: &'a VirtualSources,
    read: Cell<bool>,
}

impl SourceInput for Changing<'_> {
    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        let source = self.input.read(path, max_bytes, cancel)?;
        if path == "shared/src/leaf/mod.kgr" && self.read.replace(true) {
            return Ok(Some(SourceText {
                origin: path.into(),
                key: path.into(),
                text: "".into(),
            }));
        }
        Ok(source)
    }
}

impl InputTree for Changing<'_> {
    fn package_family(&self, key: &str, name: &str) -> Result<PackageFamily, PackageError> {
        self.input.package_family(key, name)
    }

    fn directories(
        &self,
        directory: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, PackageError> {
        self.input.directories(directory, limit, cancel)
    }
}

#[test]
fn test_roots_do_not_share_normal_dependency_discovery() {
    let cancel = CancellationToken::default();
    let mut input = local_sources("#[cfg(test)] mod cases;");
    input.files.insert(
        "tool/Kagari.toml".into(),
        "[package]\nname='tool'\nversion='1.0.0'\n[dependencies]\nshared={path='../shared'}".into(),
    );
    input.files.insert("tool/src/lib.kgr".into(), "".into());
    input.files.insert("shared/src/cases.kgr".into(), "".into());
    // Members are selected by directory. Exercise the shared package as
    // a dependency before its own test suite, then in the opposite order.
    for consumer in ["game", "tool"] {
        let options = ProjectOptions {
            selection: MemberSelection::Names(vec![consumer.into(), "shared".into()]),
            test: true,
            ..Default::default()
        };
        let project = ProjectInputs::load(&input, "", &options, &cancel).unwrap();
        let app = &project.programs()[consumer];
        let suite = &project.programs()["shared"];
        let dependency = &app.packages()[suite.root()];
        let selected = &suite.packages()[suite.root()];
        assert_eq!(dependency.tree().files.len(), 1);
        assert!(selected.tree().files.contains_key("shared/src/cases.kgr"));

        let mut database = SourceDatabase::default();
        let first = app.source_snapshot(&mut database, &cancel).unwrap();
        let second = suite.source_snapshot(&mut database, &cancel).unwrap();
        let shared = suite.root().family.package_id();
        assert!(!first.packages().scope(&shared).unwrap().test);
        assert!(second.packages().scope(&shared).unwrap().test);

        // The consumer itself has identical input bytes in both modes.
        let ordinary = project
            .graph()
            .capture(&input, app.root(), options.module_limits, &cancel)
            .unwrap();
        assert!(app.is_test());
        assert!(!ordinary.is_test());
        assert_ne!(app.fingerprint(), ordinary.fingerprint());
        assert_eq!(
            dependency.fingerprint(),
            ordinary.packages()[suite.root()].fingerprint()
        );

        let both = ProjectDiscovery::load_with_tests(&input, "", &options, &cancel).unwrap();
        let normal = both.roots[consumer].program.as_ref().unwrap();
        let test = both.test_roots[consumer].program.as_ref().unwrap();
        let own = both.test_roots["shared"].program.as_ref().unwrap();
        assert_eq!(normal.fingerprint(), ordinary.fingerprint());
        assert_eq!(test.fingerprint(), app.fingerprint());
        assert_eq!(own.fingerprint(), suite.fingerprint());
        assert!(Arc::ptr_eq(
            &normal.packages()[suite.root()],
            &test.packages()[suite.root()]
        ));
    }
}

#[test]
fn shared_discovery_has_one_request_lifetime_and_independent_root_reports() {
    let cancel = CancellationToken::default();
    let mut input = local_sources("mod leaf;");
    input.files.insert(
        "tool/Kagari.toml".into(),
        "[package]\nname='tool'\nversion='1.0.0'\n[dependencies]\nshared={path='../shared'}".into(),
    );
    input
        .files
        .insert("tool/src/lib.kgr".into(), "pub fn main() {}".into());
    input
        .files
        .insert("shared/src/leaf.kgr".into(), "pub fn n() {}".into());
    let options = ProjectOptions {
        selection: MemberSelection::Names(vec!["game".into(), "tool".into()]),
        ..ProjectOptions::default()
    };
    let capture =
        |input: &VirtualSources| ProjectDiscovery::load(input, "", &options, &cancel).unwrap();
    let first = capture(&input);
    let shared = &first.graph.members()["shared"];
    let game = &first.roots["game"];
    let tool = &first.roots["tool"];
    assert!(Arc::ptr_eq(
        &game.discoveries[shared],
        &tool.discoveries[shared]
    ));
    let kept = game.program.as_ref().unwrap().clone();
    let other = tool.program.as_ref().unwrap();
    assert!(Arc::ptr_eq(
        &kept.packages()[shared],
        &other.packages()[shared]
    ));
    assert_ne!(kept.fingerprint(), other.fingerprint());
    assert!(!kept.packages().contains_key(other.root()));
    assert!(!other.packages().contains_key(kept.root()));
    let independent = first
        .graph
        .capture(&input, kept.root(), options.module_limits, &cancel)
        .unwrap();
    assert_eq!(kept.fingerprint(), independent.fingerprint());
    let mutable = Changing {
        input: &input,
        read: Cell::new(false),
    };
    let changed = ProjectDiscovery::load(&mutable, "", &options, &cancel).unwrap();
    assert!(changed.roots["game"].program.is_some());
    assert!(changed.roots["tool"].program.is_none());
    assert!(
        changed.roots["tool"].discoveries[shared].errors()[0]
            .to_string()
            .contains("ambiguous module leaf")
    );
    let report = Arc::downgrade(&game.discoveries[shared]);
    drop(first);
    assert!(report.upgrade().is_none());

    // A new request must probe both spellings even when every prior file
    // still matches. A retained Program keeps the previous source tree.
    input
        .files
        .insert("shared/src/leaf/mod.kgr".into(), "".into());
    let conflict = capture(&input);
    let shared = &conflict.graph.members()["shared"];
    for root in conflict.roots.values() {
        assert!(root.program.is_none());
        assert!(
            root.discoveries[shared].errors()[0]
                .to_string()
                .contains("ambiguous module leaf")
        );
    }
    input.files.remove("shared/src/leaf.kgr");
    let moved = capture(&input);
    let next = moved.roots["game"].program.as_ref().unwrap();
    assert_ne!(kept.fingerprint(), next.fingerprint());
    assert_eq!(
        kept.packages()[shared].tree().files["shared/src/leaf.kgr"]
            .text
            .as_ref(),
        "pub fn n() {}"
    );
    assert!(
        next.packages()[shared]
            .tree()
            .files
            .contains_key("shared/src/leaf/mod.kgr")
    );

    input.files.remove("shared/src/leaf/mod.kgr");
    let missing = capture(&input);
    assert!(
        missing.roots["tool"].discoveries[shared].errors()[0]
            .to_string()
            .contains("missing module leaf")
    );
}
