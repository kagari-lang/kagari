use super::PackageFamily;
use crate::{host::HostSourcePackage, modules::VirtualSources};
use kagari_base::cancellation::CancellationToken;
use std::{collections::BTreeSet, sync::Arc};

#[test]
fn origin_variants_keep_equal_source_spellings_disjoint() {
    let key = "/projects/demo/Kagari.toml";
    let filesystem = PackageFamily::filesystem(key, "demo").unwrap();
    let host = PackageFamily::host(key, "demo").unwrap();
    let virtual_family = PackageFamily::virtual_manifest(key, "Kagari.toml", "demo").unwrap();

    assert_eq!(host.host_source(), Some(key));
    assert_eq!(filesystem.host_source(), None);
    assert_eq!(virtual_family.host_source(), None);
    let families = [filesystem, host, virtual_family];
    assert_eq!(families.iter().collect::<BTreeSet<_>>().len(), 3);
    assert_eq!(
        families
            .iter()
            .map(PackageFamily::package_id)
            .collect::<BTreeSet<_>>()
            .len(),
        3
    );
}

#[test]
fn host_package_requires_host_family_but_not_a_virtual_source_id() {
    let cancel = CancellationToken::default();
    let manifest = "[package]\nname = 'demo'\nversion = '1.0.0'";
    let sources = VirtualSources::new([("src/lib.kgr".into(), Arc::from(""))], &cancel).unwrap();
    let family = PackageFamily::virtual_manifest("demo", "Kagari.toml", "demo").unwrap();
    let error =
        HostSourcePackage::new(family, "rev1", manifest, sources.clone(), &cancel).unwrap_err();
    assert!(
        error.to_string().contains("require a host source family"),
        "{error}"
    );

    let family = PackageFamily::host("demo", "demo").unwrap();
    let host = HostSourcePackage::new(family.clone(), "rev1", manifest, sources, &cancel).unwrap();
    assert_eq!(host.selection().family, family);
}
