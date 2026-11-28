use super::*;
use crate::package::PackageScope;
use kagari_common::{identity::PackageId, span::Span};
use std::mem::discriminant;

fn capture(key: &str, display: &str, owner: &str, text: &str) -> CapturedSource {
    CapturedSource {
        key: key.into(),
        display_name: display.into(),
        module: ModuleIdentity::single_file(owner),
        text: text.into(),
    }
}

fn generated(name: &str, owner: &str, text: &str) -> CapturedSource {
    capture(name, name, owner, text)
}

#[test]
fn generated_refresh_preserves_editor_layers_and_retained_locations() {
    let mut db = SourceDatabase::new("/project").unwrap();
    let cancel = CancellationToken::default();
    let packages =
        PackageEnvironment::new([(PackageId("app".into()), PackageScope::default())].into())
            .unwrap();
    db.replace_captured(
        vec![capture("user.kgr", "user.kgr", "app", "disk")],
        packages.clone(),
        &cancel,
    )
    .unwrap();
    let user = db
        .set("user.kgr", "unsaved".into(), SourceLayer::Overlay)
        .unwrap();
    let name = "/project/cache/host.kgr";
    let uri = "file:///project/cache/host.kgr";
    let retained = db
        .replace_generated(
            vec![
                generated("cache/host.kgr", "host", "old"),
                generated("mem://gone", "gone", "gone"),
            ],
            &cancel,
        )
        .unwrap();
    let id = db.generated_file_id(name).unwrap();
    let old_file = retained.file(id).unwrap();
    let old_span = old_file.span(Span::new(0, 3)).unwrap();

    let current = db
        .replace_generated(
            vec![capture(uri, "./cache/host.kgr", "host", "updated")],
            &cancel,
        )
        .unwrap();
    let new_file = current.file(id).unwrap();
    assert_eq!((new_file.name(), new_file.text()), (name, "updated"));
    assert_eq!(current.revision().0, retained.revision().0 + 1);
    assert!(!current.contains(old_span));
    assert!(retained.contains(old_span));
    assert_eq!((old_file.name(), old_file.text()), (name, "old"));
    assert_eq!(db.file_id(uri), Some(id));
    assert_eq!(db.file_id("mem://gone"), None);
    assert_eq!(current.files().count(), 2);
    assert_eq!(db.generated_file_id("user.kgr"), None);
    assert!(Arc::ptr_eq(
        current.file(user).unwrap(),
        retained.file(user).unwrap()
    ));
    assert_eq!(current.file(user).unwrap().text(), "unsaved");
    assert_eq!(current.packages(), &packages);
    let same = db
        .replace_generated(vec![generated(name, "host", "updated")], &cancel)
        .unwrap();
    assert_eq!(same.revision(), current.revision());
    assert!(Arc::ptr_eq(same.file(id).unwrap(), new_file));
    db.close_overlay("user.kgr").unwrap();
    assert_eq!(db.snapshot().file(user).unwrap().text(), "disk");
    assert_eq!(
        db.snapshot().file(user).unwrap().module_identity(),
        &ModuleIdentity::single_file("app")
    );

    let moved = "/project/cache/moved.kgr";
    let next = db
        .replace_generated(vec![generated(moved, "host", "updated")], &cancel)
        .unwrap();
    let moved_id = db.generated_file_id(moved).unwrap();
    assert_ne!(moved_id, id);
    assert!(next.file(id).is_none());
    assert_eq!(db.file_id(uri), None);
    assert_eq!(current.file(id).unwrap().name(), name);

    // A whole capture replaces all layers and can make a formerly generated file editable.
    let whole = db
        .replace_captured(vec![generated(moved, "host", "updated")], packages, &cancel)
        .unwrap();
    assert!(whole.file(user).is_none());
    assert_eq!(db.generated_file_id(moved), None);
    assert_eq!(db.file_id(moved), Some(moved_id));
    assert_eq!(
        db.set(moved, "editable".into(), SourceLayer::Overlay)
            .unwrap(),
        moved_id
    );
}

#[test]
fn discovery_updates_the_base_and_binding_under_an_existing_overlay() {
    let mut db = SourceDatabase::new("/project").unwrap();
    let cancel = CancellationToken::default();
    let name = "cache/host.kgr";
    let id = db.set(name, "draft".into(), SourceLayer::Overlay).unwrap();
    let provisional = db.snapshot();
    let scan = |db: &mut SourceDatabase, disk| {
        db.replace_generated(
            vec![generated("file:///project/cache/host.kgr", "host", disk)],
            &cancel,
        )
        .unwrap()
    };
    let bound = scan(&mut db, "first disk");
    let file = bound.file(id).unwrap();
    assert_eq!(file.text(), "draft");
    assert_eq!(file.module_identity(), &ModuleIdentity::single_file("host"));
    assert_ne!(file.revision(), provisional.file(id).unwrap().revision());
    let same = scan(&mut db, "second disk");
    assert!(Arc::ptr_eq(file, same.file(id).unwrap()));
    assert_eq!(same.revision(), bound.revision());
    db.close_overlay(name).unwrap();
    assert_eq!(db.snapshot().file(id).unwrap().text(), "second disk");

    db.set(name, "last draft".into(), SourceLayer::Overlay)
        .unwrap();
    let retired = db.replace_generated(vec![], &cancel).unwrap();
    assert_eq!(db.generated_file_id(name), None);
    assert_eq!(retired.file(id).unwrap().text(), "last draft");
    db.close_overlay(name).unwrap();
    assert_eq!(db.file_id(name), None);
    assert!(db.snapshot().file(id).is_none());
}

#[test]
fn generated_refresh_rejects_conflicting_or_cancelled_batches() {
    let mut db = SourceDatabase::new("/project").unwrap();
    let cancel = CancellationToken::default();
    db.replace_captured(
        vec![capture("app://src", "user.kgr", "user", "disk")],
        PackageEnvironment::default(),
        &cancel,
    )
    .unwrap();
    let first = || generated("cache/first.kgr", "host", "first");
    let old = db.replace_generated(vec![first()], &cancel).unwrap();
    let name = "/project/cache/first.kgr";
    let id = db.generated_file_id(name).unwrap();
    assert_eq!(
        db.generated_file_id("file:///project/cache/%66irst.kgr"),
        Some(id)
    );
    assert!(matches!(
        db.bind_module("other", first().module),
        Err(SourceDatabaseError::ModuleAlreadyBound { module }) if module == first().module
    ));

    let staged = || generated("cache/next.kgr", "next", "next");
    let name_conflict =
        |name: &str| SourceDatabaseError::GeneratedNameConflict { name: name.into() };
    let module_conflict = |owner| SourceDatabaseError::ModuleAlreadyBound {
        module: ModuleIdentity::single_file(owner),
    };
    for (source, expected) in [
        (
            generated("file:///project/cache/next.kgr", "other", "other"),
            name_conflict("/project/cache/next.kgr"),
        ),
        (
            generated("app://src", "other", "other"),
            name_conflict("app://src"),
        ),
        (
            generated("./user.kgr", "other", "other"),
            name_conflict("/project/user.kgr"),
        ),
        (
            generated("cache/other.kgr", "user", "other"),
            module_conflict("user"),
        ),
        (
            generated("cache/other.kgr", "next", "other"),
            module_conflict("next"),
        ),
        (
            capture("mem://other", "cache/other.kgr", "other", "other"),
            SourceDatabaseError::GeneratedSourceNameMismatch {
                name: "mem://other".into(),
                display: "/project/cache/other.kgr".into(),
            },
        ),
    ] {
        let error = db
            .replace_generated(vec![staged(), source], &cancel)
            .unwrap_err();
        assert_eq!(discriminant(&error), discriminant(&expected), "{error:?}");
        assert_eq!(error.to_string(), expected.to_string());
    }
    cancel.cancel();
    assert!(matches!(
        db.replace_generated(vec![], &cancel),
        Err(SourceDatabaseError::CaptureCancelled)
    ));
    assert_eq!(db.file_id("cache/next.kgr"), None);
    assert_eq!(db.generated_file_id(name), Some(id));
    assert_eq!(db.snapshot().revision(), old.revision());
    assert!(Arc::ptr_eq(
        db.snapshot().file(id).unwrap(),
        old.file(id).unwrap()
    ));
}
