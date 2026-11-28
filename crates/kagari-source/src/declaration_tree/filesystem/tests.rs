use crate::declaration_tree::{
    DeclarationTreeError, load, publish,
    tests::{TestDir, owner},
};
use std::fs;

#[test]
fn only_the_designated_directory_is_read_or_rebuilt() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    let siblings = [
        ".kagari-declarations-out.stage",
        ".kagari-declarations-out.backup",
    ];
    for name in siblings {
        let directory = temp.path().join(name);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("user.txt"), name).unwrap();
    }
    assert!(load(&output, false).unwrap().is_empty());
    assert!(!output.exists());
    publish(&output, vec![(owner("game", &[]), "old".into())]).unwrap();
    fs::remove_file(output.join("game.kgr")).unwrap();
    fs::remove_dir(&output).unwrap();
    assert!(load(&output, false).unwrap().is_empty());
    publish(&output, vec![(owner("game", &[]), "new".into())]).unwrap();
    assert_eq!(load(&output, true).unwrap()[0].text, "new");
    publish(&output, Vec::new()).unwrap();
    assert!(load(&output, true).unwrap().is_empty());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 3);
    for name in siblings {
        assert_eq!(
            fs::read_to_string(temp.path().join(name).join("user.txt")).unwrap(),
            name
        );
    }
}

#[test]
fn the_working_directory_is_not_a_dedicated_output() {
    let cwd = fs::canonicalize(".").unwrap();
    assert!(
        matches!(super::project::check_destination(&cwd), Err(DeclarationTreeError::InvalidPath { path, reason: "export would replace the working directory or its ancestor" }) if path == cwd)
    );
}

#[test]
fn rebuild_refuses_identifiable_project_sources_without_claiming_other_directories() {
    let temp = TestDir::new();
    let project = temp.path();
    let manifest = project.join("Kagari.toml");
    fs::write(
        &manifest,
        "[package]\nname='app'\nversion='1.0.0'\nroot='absent/../authored/scripts/main.kgr'\n",
    )
    .unwrap();
    let sources = project.join("authored/scripts");
    let nested = sources.join("ui");
    let conventional = project.join("src");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&conventional).unwrap();
    fs::write(sources.join("main.kgr"), "root").unwrap();
    fs::write(nested.join("view.kgr"), "user edit").unwrap();
    fs::write(conventional.join("lib.kgr"), "keep").unwrap();
    for destination in [
        project,
        &conventional,
        &project.join("authored"),
        &sources,
        &nested,
    ] {
        assert!(
            matches!(publish(destination, Vec::new()), Err(DeclarationTreeError::ProjectSource { output, manifest: origin }) if output == fs::canonicalize(destination).unwrap() && origin == fs::canonicalize(&manifest).unwrap())
        );
    }
    assert_eq!(
        fs::read_to_string(sources.join("main.kgr")).unwrap(),
        "root"
    );
    assert_eq!(
        fs::read_to_string(nested.join("view.kgr")).unwrap(),
        "user edit"
    );
    assert_eq!(
        fs::read_to_string(conventional.join("lib.kgr")).unwrap(),
        "keep"
    );
    let export = project.join("artifacts/exports");
    publish(&export, vec![(owner("pkg", &[]), "first".into())]).unwrap();
    let indirect = export.join("../exports");
    assert!(
        matches!(publish(&indirect, Vec::new()), Err(DeclarationTreeError::InvalidPath { path, reason: "export directory must not contain `..`" }) if path == indirect)
    );
    assert_eq!(fs::read_to_string(export.join("pkg.kgr")).unwrap(), "first");
    publish(&export, Vec::new()).unwrap();
    assert!(load(&export, true).unwrap().is_empty());
}

#[test]
fn retry_rebuilds_an_interrupted_tree_with_an_empty_module_directory() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    // One file was written; publication stopped after creating the next file's parent.
    let parent = output.join("acme-game/api");
    fs::create_dir_all(&parent).unwrap();
    fs::write(output.join("acme-game.kgr"), "partial generation").unwrap();

    publish(
        &output,
        vec![(owner("acme-game", &["api", "player"]), "complete".into())],
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(parent.join("player.kgr")).unwrap(),
        "complete"
    );
    assert!(!output.join("acme-game.kgr").exists());
}

#[test]
fn foreign_contents_refuse_the_entire_rebuild() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    publish(&output, vec![(owner("game", &[]), "old".into())]).unwrap();
    let foreign = output.join("notes");
    fs::create_dir(&foreign).unwrap();
    let note = foreign.join("draft.txt");
    fs::write(&note, "keep").unwrap();
    assert!(
        matches!(publish(&output, Vec::new()), Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("notes/draft.txt"))
    );
    assert_eq!(fs::read_to_string(&note).unwrap(), "keep");
    fs::remove_file(note).unwrap();
    let invalid = foreign.join("draft-notes");
    fs::create_dir(&invalid).unwrap();
    assert!(
        matches!(publish(&output, Vec::new()), Err(DeclarationTreeError::InvalidDiskOwner { path, .. }) if path.ends_with("notes/draft-notes"))
    );
    assert!(invalid.is_dir());
    assert_eq!(fs::read_to_string(output.join("game.kgr")).unwrap(), "old");
}
