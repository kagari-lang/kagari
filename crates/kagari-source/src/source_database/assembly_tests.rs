use super::*;
use crate::package::PackageScope;

#[test]
fn library_assembly_applies_only_explicit_alias_and_prelude_recipients() {
    let consumer = PackageId("app".into());
    let alias_only = PackageId("tool".into());
    let library = PackageId("library".into());
    let untouched = PackageId("support".into());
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
    let prelude = ModuleIdentity {
        package: library.clone(),
        path: vec!["convenience".into()],
    };
    let source = Arc::new(
        SourceFile::new_in_module("memory://convenience.kgr", "", prelude.clone()).unwrap(),
    );
    let defaults = [
        ImportDefaults {
            importers: &[consumer.clone()].into(),
            aliases: &BTreeMap::new(),
            prelude: Some(&prelude),
        },
        ImportDefaults {
            importers: &[alias_only.clone()].into(),
            aliases: &[("lib".into(), library.clone())].into(),
            prelude: None,
        },
    ];
    let cancel = Default::default();
    assert!(matches!(
        raw.clone().assemble([], &BTreeMap::new(), defaults, &cancel),
        Err(SourceAssemblyError::Packages(PackageEnvironmentError::MissingPreludePackage { module }))
            if module == prelude
    ));
    assert_eq!(raw.packages().scope(&consumer), Some(&package_scope));
    assert!(raw.packages().scope(&library).is_none());
    let assembled = raw
        .assemble([source.clone()], &BTreeMap::new(), defaults, &cancel)
        .unwrap();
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
