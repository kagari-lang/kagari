//! Ordinary source captures paired with independently verified standard provider evidence.

use crate::{
    namespaces,
    selection::{Selection, StdModule},
};
use kagari_base::identity::ModuleIdentity;
use kagari_core_source::include_foundation;
use kagari_source::{
    identity::FileId,
    package::PackageEnvironment,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_std_source::{add_standard_defaults, profile::Profile};
use std::collections::BTreeMap;

pub(crate) fn capture(name: &str, text: &str, output: bool) -> (SourceSnapshot, FileId) {
    // Analyzer dev-dependencies can enable authored groups with no installed provider.
    let groups = Selection::standard()
        .iter()
        .map(StdModule::name)
        .filter(|&group| output || group != "io");
    capture_profile(name, text, Profile::from_names(groups).unwrap())
}

pub(crate) fn capture_profile(
    name: &str,
    text: &str,
    profile: Profile,
) -> (SourceSnapshot, FileId) {
    let (input, root) = capture_authored(name, text, profile);
    (
        include_foundation(input, &Default::default()).unwrap(),
        root,
    )
}

// Tests that add a package must do so before projecting foundation imports.
fn capture_authored(name: &str, text: &str, profile: Profile) -> (SourceSnapshot, FileId) {
    let modules = profile.documents();
    let mut packages = BTreeMap::new();
    let mut documents: Vec<_> = modules
        .map(|module| {
            let identity = module.module_identity().clone();
            packages.entry(identity.package().clone()).or_default();
            let name = format!(
                "{}.kgr",
                namespaces::source_module(&identity).replace("::", "/")
            );
            CapturedSource {
                key: name.clone(),
                display_name: name,
                module: identity,
                text: module.text().to_owned(),
            }
        })
        .collect();
    let client = ModuleIdentity::single_file(name);
    packages.entry(client.package().clone()).or_default();
    documents.push(CapturedSource {
        key: name.into(),
        display_name: name.into(),
        module: client.clone(),
        text: text.into(),
    });
    let packages = PackageEnvironment::from_projection(packages).unwrap();

    let input = SourceDatabase::default()
        .replace_captured(documents, packages, &Default::default())
        .unwrap();
    let mut assembly = input.assembly();
    add_standard_defaults(&mut assembly, [client.package()]);
    let input = assembly.finish(&Default::default()).unwrap();
    let root = input.module(&client).unwrap().id();
    (input, root)
}
