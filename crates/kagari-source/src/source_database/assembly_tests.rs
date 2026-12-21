use super::*;
use crate::package::PackageScope;

#[test]
fn library_assembly_applies_only_explicit_alias_and_prelude_recipients() {
    let consumer = PackageId::new("app");
    let alias_only = PackageId::new("tool");
    let library = PackageId::new("library");
    let untouched = PackageId::new("support");
    let package_scope = PackageScope {
        selection_fingerprint: Some([9; 32].into()),
        ..Default::default()
    };
    let packages = PackageEnvironment::from_projection(
        [
            (consumer.clone(), package_scope.clone()),
            (alias_only.clone(), PackageScope::default()),
            (untouched.clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let raw = SourceSnapshot::default().with_packages(packages);
    let prelude = ModuleIdentity::new(library.clone(), ["convenience"]).unwrap();
    let source = Arc::new(
        SourceFile::new_in_module("memory://convenience.kgr", "", prelude.clone()).unwrap(),
    );
    let aliases: BTreeMap<_, _> = [("lib".into(), library.clone())].into();
    let cancel = Default::default();
    let mut missing = raw.clone().assembly();
    missing
        .add_prelude([&consumer], &prelude)
        .add_aliases([&alias_only], &aliases);
    assert!(matches!(
        missing.finish(&cancel),
        Err(SourceAssemblyError::Packages(PackageEnvironmentError::MissingPreludePackage { module }))
            if module == prelude
    ));
    assert_eq!(raw.packages().scope(&consumer), Some(&package_scope));
    assert!(raw.packages().scope(&library).is_none());
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let mut interrupted = raw.clone().assembly();
    interrupted
        .add_files([source.clone()])
        .add_aliases([&consumer], &aliases);
    assert!(matches!(
        interrupted.finish(&cancelled),
        Err(SourceAssemblyError::Documents(
            SourceDatabaseError::CaptureCancelled
        ))
    ));
    assert_eq!(raw.packages().scope(&consumer), Some(&package_scope));
    let mut assembly = raw.assembly();
    assembly
        .add_files([source.clone()])
        .add_prelude([&consumer], &prelude)
        .add_aliases([&alias_only], &aliases);
    let assembled = assembly.finish(&cancel).unwrap();
    let scope = assembled.packages().scope(&consumer).unwrap();
    assert_eq!(scope.prelude.as_ref(), Some(&prelude));
    assert_eq!(
        scope.selection_fingerprint,
        package_scope.selection_fingerprint
    );
    assert!(scope.dependency_aliases.is_empty());
    let scope = assembled.packages().scope(&alias_only).unwrap();
    assert_eq!(scope.dependency_aliases["lib"], library);
    assert!(scope.prelude.is_none());
    for owner in [&library, &untouched] {
        assert_eq!(
            assembled.packages().scope(owner),
            Some(&PackageScope::default())
        );
    }
    assert!(Arc::ptr_eq(assembled.module(&prelude).unwrap(), &source));
}
