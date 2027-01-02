use super::{DeclarationTreeError, codec::decode, load, profile, publish};
use crate::{
    package::PackageEnvironment,
    source_database::{CapturedSource, SourceDatabase, SourceDatabaseError, SourceLayer},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, ModuleIdentityError},
};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicUsize, Ordering},
};

pub(super) struct TestDir(PathBuf);

impl TestDir {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let candidate =
                env::temp_dir().join(format!("kagari-declarations-{}-{number}", process::id()));
            match fs::create_dir(&candidate) {
                Ok(()) => return Self(candidate),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create test directory: {error}"),
            }
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn owner(package: &str, path: &[&str]) -> ModuleIdentity {
    ModuleIdentity::new(package, path).unwrap()
}

#[test]
fn component_decoder_rejects_aliases_and_unsafe_disk_spellings() {
    for name in [
        "", ".", "..", "aux", "com1", "a.", "a ", "foo/bar", "foo\\bar", "A", "é", "%", "%2F",
        "%61", "%ff",
    ] {
        assert_eq!(decode(name), None, "accepted {name:?}");
    }
    for (name, decoded) in [
        ("%61ux", "aux"),
        ("%2e%2e", ".."),
        ("a%2e%20", "a. "),
        ("%5c", "\\"),
    ] {
        assert_eq!(decode(name).as_deref(), Some(decoded));
    }
}

#[test]
fn publish_and_load_use_canonical_names_and_replace_the_complete_set() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    let fixtures = [
        ("acme-game.kgr", owner("acme-game", &[]), "root text"),
        (
            "acme-game/api.kgr",
            owner("acme-game", &["api"]),
            "api text",
        ),
        (
            "acme-game/api/player.kgr",
            owner("acme-game", &["api", "player"]),
            "deeper text",
        ),
        (
            "acme%2fgame%25caf%c3%a9/%43afe.kgr",
            owner("acme/game%café", &["Cafe"]),
            "escaped text",
        ),
        ("%61ux/%41pi.kgr", owner("aux", &["Api"]), "uppercase text"),
        ("%61ux/api.kgr", owner("aux", &["api"]), "lowercase text"),
    ];
    publish(
        &output,
        fixtures
            .iter()
            .map(|(_, module, text)| (module.clone(), (*text).into()))
            .collect(),
    )
    .unwrap();
    let documents = load(&output, true).unwrap();
    assert_eq!(documents.len(), fixtures.len());
    for (relative, module, text) in &fixtures {
        let expected = output.join(relative);
        let captured = documents
            .iter()
            .find(|document| &document.module == module)
            .unwrap();
        assert_eq!(&captured.text, text);
        assert_eq!(captured.key, captured.display_name);
        assert!(captured.key.ends_with(relative));
        assert_eq!(
            fs::canonicalize(&captured.key).unwrap(),
            fs::canonicalize(expected).unwrap()
        );
    }
    assert!(!output.join("%61ux.kgr").exists());

    let (_, module, _) = &fixtures[1];
    publish(&output, vec![(module.clone(), "replacement".into())]).unwrap();
    let documents = load(&output, true).unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(&documents[0].module, module);
    assert_eq!(documents[0].text, "replacement");
    assert!(!output.join("acme-game.kgr").exists());
    assert!(!output.join("acme-game/api").exists());
}

#[test]
fn missing_output_is_optional_without_creating_its_parent() {
    let temp = TestDir::new();
    let parent = temp.path().join("not-created");
    let output = parent.join("out");
    assert!(load(&output, false).unwrap().is_empty());
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::MissingDirectory { path }) if path == output)
    );
    assert!(!parent.exists());
    fs::create_dir(&parent).unwrap();
    assert!(load(&output, false).unwrap().is_empty());
    assert!(fs::read_dir(&parent).unwrap().next().is_none());
    let nested = parent.join("first/second/out");
    publish(&nested, vec![(owner("pkg", &[]), "published".into())]).unwrap();
    assert_eq!(
        fs::read_to_string(nested.join("pkg.kgr")).unwrap(),
        "published"
    );
}

#[test]
fn invalid_batch_leaves_the_previous_output_intact() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    let module = owner("game", &[]);
    publish(&output, vec![(module.clone(), "old".into())]).unwrap();
    let result = publish(
        &output,
        vec![
            (module.clone(), "one".into()),
            (module.clone(), "two".into()),
        ],
    );
    assert!(
        matches!(result, Err(DeclarationTreeError::DuplicateOwner { module: duplicate }) if duplicate == module)
    );
    let invalid = owner(&"a".repeat(252), &[]);
    assert!(
        matches!(publish(&output, vec![(module, "new".into()), (invalid.clone(), String::new())]), Err(DeclarationTreeError::InvalidModule { module, .. }) if module == invalid)
    );
    assert_eq!(fs::read_to_string(output.join("game.kgr")).unwrap(), "old");
}

#[test]
fn invalid_module_segment_is_rejected_on_both_sides_of_the_codec() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    let module = owner("acme-game", &["api-v2"]);
    assert!(
        matches!(publish(&output, vec![(module.clone(), String::new())]), Err(DeclarationTreeError::InvalidOwner { module: rejected, source: ModuleIdentityError::InvalidSegment(segment) }) if rejected == module && segment == "api-v2")
    );
    assert!(!output.exists());
    fs::create_dir_all(output.join("acme-game")).unwrap();
    let relative = "acme-game/api-v2.kgr";
    fs::write(output.join(relative), "keep").unwrap();
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::InvalidDiskOwner { path, source: ModuleIdentityError::InvalidSegment(segment) }) if path.ends_with(relative) && segment == "api-v2")
    );
    assert!(matches!(
        publish(&output, Vec::new()),
        Err(DeclarationTreeError::InvalidDiskOwner { .. })
    ));
    assert_eq!(fs::read_to_string(output.join(relative)).unwrap(), "keep");
}

#[test]
fn independent_source_bindings_cannot_bypass_the_disk_segment_rule() {
    let mut db = SourceDatabase::default();
    let name = "my-script.kgr";
    let id = db.set(name, "before".into(), SourceLayer::Base).unwrap();
    let before = db.snapshot();
    let module = owner("acme-game", &["api", "Self"]);
    let captured = |key: &str| CapturedSource {
        key: key.into(),
        display_name: name.into(),
        module: module.clone(),
        text: "after".into(),
    };
    let cancel = CancellationToken::default();
    let physical = db.source_name(name).unwrap();
    for (error, expected) in [
        (
            db.bind_module(name, module.clone()).unwrap_err(),
            physical.as_str(),
        ),
        (
            db.replace_captured(
                vec![captured("host://opaque")],
                PackageEnvironment::default(),
                &cancel,
            )
            .unwrap_err(),
            name,
        ),
        (
            db.replace_generated(vec![captured(name)], &cancel)
                .unwrap_err(),
            physical.as_str(),
        ),
    ] {
        assert!(
            matches!(error, SourceDatabaseError::InvalidModuleIdentity { name: rejected_name, module: rejected_module, source: ModuleIdentityError::InvalidSegment(segment) } if rejected_name == expected && rejected_module == module && segment == "Self")
        );
    }
    assert_eq!(db.snapshot().revision(), before.revision());
    assert_eq!(db.snapshot().file(id).unwrap().text(), "before");
}

#[test]
fn load_rejects_noncanonical_disk_names_and_invalid_text() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    publish(&output, vec![(owner("game", &[]), "valid".into())]).unwrap();
    let unexpected = output.join("%67ame.kgr");
    fs::write(&unexpected, "alias").unwrap();
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::InvalidPath { path, reason: "noncanonical component encoding" }) if path.ends_with("%67ame.kgr"))
    );
    fs::remove_file(unexpected).unwrap();
    let unexpected = output.join("Game");
    fs::create_dir(&unexpected).unwrap();
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::InvalidPath { path, reason: "noncanonical component encoding" }) if path.ends_with("Game"))
    );
    fs::remove_dir(unexpected).unwrap();
    fs::write(output.join("game.kgr"), [0xff]).unwrap();
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::Io { operation: "read declaration", path, source }) if path.ends_with("game.kgr") && source.kind() == io::ErrorKind::InvalidData)
    );
}

#[cfg(unix)]
#[test]
fn links_cannot_redirect_a_scan_or_rebuild() {
    use std::os::unix::fs::symlink;

    let temp = TestDir::new();
    let output = temp.path().join("out");
    let physical = temp.path().join("outside");
    publish(&output, Vec::new()).unwrap();
    publish(&physical, vec![(owner("game", &[]), "outside text".into())]).unwrap();
    symlink(physical.join("game.kgr"), output.join("game.kgr")).unwrap();
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::InvalidPath { path, reason: "links and reparse points are not allowed" }) if path.ends_with("out/game.kgr"))
    );
    assert!(
        matches!(publish(&output, Vec::new()), Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("out/game.kgr"))
    );
    fs::remove_file(output.join("game.kgr")).unwrap();
    fs::remove_dir(&output).unwrap();
    symlink(&physical, &output).unwrap();
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::InvalidPath { path, reason: "links and reparse points are not allowed" }) if path.ends_with("out"))
    );
    assert!(
        matches!(publish(&output, Vec::new()), Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("out"))
    );
    assert!(
        matches!(publish(&output.join("nested"), Vec::new()), Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("out"))
    );
    assert!(!physical.join("nested").exists());
    assert_eq!(
        fs::read_to_string(physical.join("game.kgr")).unwrap(),
        "outside text"
    );
}

#[cfg(windows)]
#[test]
fn junctions_cannot_redirect_a_scan_or_rebuild() {
    let temp = TestDir::new();
    let output = temp.path().join("out");
    let outside = temp.path().join("outside");
    publish(&output, Vec::new()).unwrap();
    publish(&outside, vec![(owner("game", &[]), "outside text".into())]).unwrap();
    // Junction creation does not require Developer Mode or symlink privilege.
    let result = process::Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J", r"out\host", "outside"])
        .current_dir(temp.path())
        .output()
        .unwrap();
    assert!(result.status.success(), "mklink /J failed: {result:?}");
    assert_eq!(
        fs::read_to_string(output.join("host/game.kgr")).unwrap(),
        "outside text"
    );
    assert!(
        matches!(load(&output, true), Err(DeclarationTreeError::InvalidPath { path, reason: "links and reparse points are not allowed" }) if path.ends_with("out/host"))
    );
    assert!(
        matches!(publish(&output, Vec::new()), Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("out/host"))
    );
    assert!(
        matches!(publish(&output.join("host/nested"), Vec::new()), Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("out/host"))
    );
    assert!(!outside.join("nested").exists());
    assert_eq!(
        fs::read_to_string(outside.join("game.kgr")).unwrap(),
        "outside text"
    );
}

#[test]
fn sdk_profile_tracks_its_own_generation_and_preserves_user_files() {
    let project = TestDir::new();
    let dir = project.path().join("declarations");
    let file = project.path().join("std-profile.toml");
    let api = owner("game", &["api"]);
    let batch = vec![(api, "pub native fn score() -> i32;".into())];
    fs::write(&file, "modules = []").unwrap();
    assert!(
        matches!(profile::publish(&dir, batch.clone(), &["json"], None),
        Err(DeclarationTreeError::InvalidPath { path, .. }) if path.ends_with("std-profile.toml"))
    );
    assert!(!dir.exists());
    assert_eq!(fs::read_to_string(&file).unwrap(), "modules = []");
    fs::remove_file(&file).unwrap();

    profile::publish(&dir, batch.clone(), &["json"], None).unwrap();
    let capture = profile::capture(&dir, true).unwrap();
    assert_eq!(capture.modules.unwrap(), ["json"]);
    assert_eq!(capture.documents[0].module, batch[0].0);
    fs::remove_file(&capture.documents[0].display_name).unwrap();
    assert!(matches!(profile::capture(&dir, false),
        Err(DeclarationTreeError::InvalidPath { reason, .. }) if reason.contains("do not match")));
    fs::remove_dir(dir.join("game")).unwrap();
    profile::publish(&dir, batch, &[], None).unwrap();
    let capture = profile::capture(&dir, true).unwrap();
    assert_eq!(capture.modules, Some(Vec::new()));
    assert_eq!(capture.documents.len(), 1);
}

#[test]
fn standalone_requires_complete_bounded_sdk_metadata() {
    let project = TestDir::new();
    let dir = project.path().join(".kagari-host/declarations");
    let file = profile::path(&dir);
    publish(&dir, Vec::new()).unwrap();
    assert!(profile::capture_standalone(&dir).is_err());
    fs::write(&file, "modules = []").unwrap();
    assert!(profile::capture(&dir, true).is_ok());
    assert!(profile::capture_standalone(&dir).is_err());
    fs::remove_file(&file).unwrap();
    profile::publish(&dir, Vec::new(), &[], None).unwrap();
    let captured = profile::capture_standalone(&dir).unwrap();
    assert_eq!(captured.modules, Some(Vec::new()));
    assert!(captured.documents.is_empty());
    fs::remove_dir(&dir).unwrap();
    assert!(matches!(
        profile::capture_standalone(&dir),
        Err(DeclarationTreeError::MissingDirectory { .. })
    ));
    fs::write(&file, vec![b' '; 1024 * 1024 + 1]).unwrap();
    assert!(
        matches!(profile::capture_standalone(&dir), Err(DeclarationTreeError::InvalidPath { reason, .. }) if reason.contains("1 MiB"))
    );
}
