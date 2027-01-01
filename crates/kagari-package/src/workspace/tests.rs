use crate::test_support as support;

use crate::{
    error::PackageError,
    filesystem::FilesystemSources,
    input::InputTree,
    manifest::{DependencySource, MAX_MANIFEST_BYTES},
    modules::{SourceInput, VirtualSources},
    workspace::{MemberSelection, WorkspaceInputs, WorkspaceLimits},
};
use kagari_base::cancellation::CancellationToken;
use std::{fs, sync::Arc};
use support::{link_directory, scratch};

const APP_MANIFEST: &str = "[package]\nname = 'app'\nversion = '1.0.0'";

fn load(input: &impl InputTree, directory: &str) -> WorkspaceInputs {
    WorkspaceInputs::load(
        input,
        directory,
        WorkspaceLimits::default(),
        Default::default(),
        &CancellationToken::default(),
    )
    .unwrap()
}

fn selected(workspace: &WorkspaceInputs, selection: MemberSelection) -> Vec<String> {
    workspace
        .select(&selection)
        .unwrap()
        .iter()
        .map(|(_, package)| package.manifest.name.clone())
        .collect()
}

#[test]
fn virtual_workspace_discovers_globs_auto_members_inheritance_and_member_defaults() {
    let files = [
        (
            "Kagari.toml",
            r#"
[workspace]
members = ["packages/*"]
exclude = ["packages/excluded"]
default-members = ["packages/game"]
[workspace.dependencies]
shared = { path = "shared" }
"#,
        ),
        (
            "packages/game/Kagari.toml",
            "[package]\nname = 'game'\nversion = '1.0.0'\n[dependencies]\nshared.workspace = true",
        ),
        (
            "packages/tool/Kagari.toml",
            "[package]\nname = 'tool'\nversion = '1.0.0'",
        ),
        (
            "packages/excluded/Kagari.toml",
            "malformed excluded manifest",
        ),
        (
            "shared/Kagari.toml",
            "[package]\nname = 'shared'\nversion = '1.0.0'\n[dependencies]\nleaf = { path = '../leaf' }",
        ),
        (
            "leaf/Kagari.toml",
            "[package]\nname = 'leaf'\nversion = '1.0.0'",
        ),
        ("packages/tool/src/lib.kgr", "invalid unselected body"),
    ];
    let input = support::sources(&files);
    let workspace = load(&input, "");
    assert_eq!(workspace.members.len(), 4);
    assert_eq!(selected(&workspace, MemberSelection::Default), ["game"]);
    assert_eq!(
        selected(&workspace, MemberSelection::Workspace),
        ["leaf", "game", "tool", "shared"]
    );
    assert_eq!(
        selected(
            &workspace,
            MemberSelection::Names(vec!["shared".into(), "tool".into()])
        ),
        ["tool", "shared"]
    );
    assert_eq!(
        workspace.members["packages/game"].manifest.dependencies["shared"].source,
        DependencySource::Path("shared".into())
    );
    assert!(
        workspace.members["packages/tool"]
            .manifest
            .dependencies
            .is_empty()
    );
    let member = load(&input, "packages/tool");
    assert_eq!(selected(&member, MemberSelection::Default), ["tool"]);
    assert_eq!(member.default_members, workspace.default_members);
    assert_eq!(
        member.members["shared"].family.package_id(),
        workspace.members["shared"].family.package_id()
    );
    assert!(
        workspace
            .select(&MemberSelection::Names(vec!["missing".into()]))
            .is_err()
    );
}

#[test]
fn root_package_and_standalone_select_one_root_without_creating_dependencies() {
    let root = load(
        &support::sources(&[
            (
                "Kagari.toml",
                "[package]\nname = 'root'\nversion = '1.0.0'\n[workspace]\nmembers = ['child']",
            ),
            (
                "child/Kagari.toml",
                "[package]\nname = 'child'\nversion = '1.0.0'",
            ),
        ]),
        "",
    );
    assert_eq!(selected(&root, MemberSelection::Default), ["root"]);
    assert!(root.members[""].manifest.dependencies.is_empty());
    let standalone = load(
        &support::sources_with_id("test/standalone-app", &[("app/Kagari.toml", APP_MANIFEST)]),
        "app",
    );
    assert_eq!(selected(&standalone, MemberSelection::Workspace), ["app"]);
    assert_eq!(standalone.directory, "app");
}

#[test]
fn explicit_external_members_keep_their_workspace_and_acquired_family() {
    let files = [
        (
            "project/Kagari.toml",
            "[workspace]\nmembers = ['../external']",
        ),
        (
            "external/Kagari.toml",
            "[package]\nname = 'external'\nversion = '1.0.0'\nworkspace = '../project'",
        ),
    ];
    let input = support::sources(&files);
    let workspace = load(&input, "external");
    let manifest = input
        .read(
            "external/Kagari.toml",
            MAX_MANIFEST_BYTES,
            &CancellationToken::default(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(workspace.directory, "project");
    assert_eq!(
        workspace.members["external"].family,
        input.package_family(&manifest.key, "external").unwrap()
    );
    assert_eq!(selected(&workspace, MemberSelection::Default), ["external"]);
}

#[test]
fn excluded_packages_can_be_standalone_but_unlisted_packages_cannot_inherit_membership() {
    let files = [
        ("Kagari.toml", "[workspace]\nexclude = ['excluded']"),
        (
            "excluded/Kagari.toml",
            "[package]\nname = 'excluded'\nversion = '1.0.0'",
        ),
        (
            "unlisted/Kagari.toml",
            "[package]\nname = 'unlisted'\nversion = '1.0.0'",
        ),
    ];
    let input = support::sources(&files);
    let excluded = load(&input, "excluded");
    assert_eq!(excluded.directory, "excluded");
    assert_eq!(
        selected(&excluded, MemberSelection::Workspace),
        ["excluded"]
    );
    let error = WorkspaceInputs::load(
        &input,
        "unlisted",
        WorkspaceLimits::default(),
        Default::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("not a member"), "{error}");
}

#[test]
fn nested_workspaces_are_not_merged_and_duplicate_member_names_are_rejected() {
    let cancel = CancellationToken::default();
    for (files, expected) in [
        (
            vec![
                ("Kagari.toml", "[workspace]\nmembers = ['nested/child']"),
                ("nested/Kagari.toml", "[workspace]\nmembers = ['child']"),
                (
                    "nested/child/Kagari.toml",
                    "[package]\nname = 'child'\nversion = '1.0.0'",
                ),
            ],
            "another workspace",
        ),
        (
            vec![
                ("Kagari.toml", "[workspace]\nmembers = ['a', 'b']"),
                (
                    "a/Kagari.toml",
                    "[package]\nname = 'same'\nversion = '1.0.0'",
                ),
                (
                    "b/Kagari.toml",
                    "[package]\nname = 'same'\nversion = '2.0.0'",
                ),
            ],
            "duplicate workspace package name",
        ),
        (
            vec![("Kagari.toml", "[workspace]\ndefault-members = ['absent']")],
            "not a workspace member",
        ),
    ] {
        let error = WorkspaceInputs::load(
            &support::sources(&files),
            "",
            WorkspaceLimits::default(),
            Default::default(),
            &cancel,
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn whole_workspace_configuration_errors_block_single_member_selection() {
    let files = [
        ("Kagari.toml", "[workspace]\nmembers = ['good', 'bad']"),
        (
            "good/Kagari.toml",
            "[package]\nname = 'good'\nversion = '1.0.0'",
        ),
        (
            "bad/Kagari.toml",
            "[package]\nname = 'bad'\nversion = '1.0.0'\n[dependencies]\nmissing.workspace = true",
        ),
    ];
    let error = WorkspaceInputs::load(
        &support::sources(&files),
        "good",
        WorkspaceLimits::default(),
        Default::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing workspace dependency missing"),
        "{error}"
    );
}

#[test]
fn discovery_checks_input_bounds_and_cancellation() {
    let sources = support::sources(&[
        ("Kagari.toml", "[workspace]\nmembers = ['packages/*']"),
        (
            "packages/a/Kagari.toml",
            "[package]\nname = 'a'\nversion = '1.0.0'",
        ),
    ]);
    let cancel = CancellationToken::default();
    for limits in [
        WorkspaceLimits {
            max_manifests: 1,
            ..WorkspaceLimits::default()
        },
        WorkspaceLimits {
            max_directories: 1,
            ..WorkspaceLimits::default()
        },
    ] {
        assert!(
            WorkspaceInputs::load(&sources, "", limits, Default::default(), &cancel)
                .unwrap_err()
                .to_string()
                .contains("limit")
        );
    }
    cancel.cancel();
    assert!(matches!(
        WorkspaceInputs::load(
            &sources,
            "",
            WorkspaceLimits::default(),
            Default::default(),
            &cancel
        ),
        Err(PackageError::Cancelled)
    ));
}

#[test]
fn filesystem_checkouts_keep_virtual_members_and_defaults_but_not_family_ids() {
    let files = [
        (
            "project/Kagari.toml",
            "[workspace]\nmembers = ['packages/*', '../external']\ndefault-members = ['packages/a']",
        ),
        (
            "project/packages/a/Kagari.toml",
            "[package]\nname = 'a'\nversion = '1.0.0'",
        ),
        (
            "external/Kagari.toml",
            "[package]\nname = 'external'\nversion = '1.0.0'\nworkspace = '../project'",
        ),
    ];
    let load_checkout = || {
        let root = scratch();
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        load(&FilesystemSources::new(&root).unwrap(), "project")
    };
    let virtual_workspace = load(&support::sources(&files), "project");
    let first = load_checkout();
    let second = load_checkout();
    for checkout in [&first, &second] {
        assert_eq!(checkout.default_members, virtual_workspace.default_members);
        assert!(checkout.members.keys().eq(virtual_workspace.members.keys()));
    }
    for (directory, member) in &first.members {
        let id = member.family.package_id();
        assert_ne!(id, second.members[directory].family.package_id());
        assert_ne!(id, virtual_workspace.members[directory].family.package_id());
    }
}

#[test]
fn local_family_uses_the_canonical_manifest_across_aliases_and_input_roots() {
    let root = scratch();
    let app = root.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(app.join("Kagari.toml"), APP_MANIFEST).unwrap();
    link_directory(&app, &root.join("alias")).unwrap();

    let input = FilesystemSources::new(&root).unwrap();
    let direct = load(&input, "app");
    let alias = load(&input, "alias");
    let narrower_root = load(&FilesystemSources::new(&app).unwrap(), "");
    let id = direct.members["app"].family.package_id();
    assert_eq!(id, alias.members["alias"].family.package_id());
    assert_eq!(id, narrower_root.members[""].family.package_id());
}

#[test]
fn virtual_family_uses_the_source_id_and_manifest_key() {
    let files = [
        ("app/Kagari.toml", APP_MANIFEST),
        ("copy/Kagari.toml", APP_MANIFEST),
    ];
    let first = support::sources_with_id("test/first-project", &files);
    let rebuilt = support::sources_with_id("test/first-project", &files);
    let second = support::sources_with_id("test/second-project", &files);
    let id = load(&first, "app").members["app"].family.package_id();
    let labelled = first.clone().with_display_prefix("net://app/").unwrap();
    let cancel = CancellationToken::default();
    let manifest = labelled
        .read("app/Kagari.toml", 1024, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(manifest.key, "app/Kagari.toml");
    assert_eq!(manifest.origin, "net://app/app/Kagari.toml");
    assert_eq!(
        id,
        load(&labelled, "app").members["app"].family.package_id()
    );
    for invalid in ["", "  ", "bad\0prefix", "line\n"] {
        assert!(first.clone().with_display_prefix(invalid).is_err());
    }
    assert_eq!(id, load(&rebuilt, "app").members["app"].family.package_id());
    assert_ne!(id, load(&second, "app").members["app"].family.package_id());
    assert_ne!(id, load(&first, "copy").members["copy"].family.package_id());
}

#[test]
fn virtual_project_requires_a_nonblank_source_id() {
    let cancel = CancellationToken::default();
    let input =
        VirtualSources::new([("Kagari.toml".into(), Arc::from(APP_MANIFEST))], &cancel).unwrap();
    let error = WorkspaceInputs::load(
        &input,
        "",
        WorkspaceLimits::default(),
        Default::default(),
        &cancel,
    )
    .unwrap_err();
    assert!(
        matches!(&error, PackageError::Input { message, .. } if message.contains("requires a source ID")),
        "{error}"
    );
    let error = input.with_source_id("   ").unwrap_err();
    assert!(
        matches!(&error, PackageError::Input { message, .. } if message.contains("source ID")),
        "{error}"
    );
}

#[test]
fn recursive_workspace_patterns_fail_at_depth_bounds_instead_of_publishing_partial_membership() {
    let files = [
        (
            "Kagari.toml",
            "[workspace]\nmembers = ['packages/**/member']",
        ),
        (
            "packages/one/two/member/Kagari.toml",
            "[package]\nname = 'member'\nversion = '1.0.0'",
        ),
    ];
    let provider = support::sources(&files);
    let cancel = CancellationToken::default();
    let error = WorkspaceInputs::load(
        &provider,
        "",
        WorkspaceLimits {
            max_depth: 1,
            ..WorkspaceLimits::default()
        },
        Default::default(),
        &cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains("depth exceeds limit"), "{error}");
    assert_eq!(load(&provider, "").members.len(), 1);
}

#[test]
fn workspace_rejects_two_members_pointing_at_one_physical_manifest() {
    let root = scratch();
    fs::create_dir(root.join("shared")).unwrap();
    fs::write(
        root.join("Kagari.toml"),
        "[workspace]\nmembers = ['one', 'two']",
    )
    .unwrap();
    fs::write(
        root.join("shared/Kagari.toml"),
        "[package]\nname = 'shared'\nversion = '1.0.0'",
    )
    .unwrap();
    link_directory(&root.join("shared"), &root.join("one")).unwrap();
    link_directory(&root.join("shared"), &root.join("two")).unwrap();
    let error = WorkspaceInputs::load(
        &FilesystemSources::new(&root).unwrap(),
        "",
        WorkspaceLimits::default(),
        Default::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("manifest already loaded"),
        "{error}"
    );
}
