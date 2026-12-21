//! Ordinary source captures paired with independently verified standard provider evidence.

use crate::namespaces;
use kagari_base::identity::ModuleIdentity;
use kagari_core_source::include_foundation;
use kagari_source::{
    identity::FileId,
    library_source::packaged_text,
    package::PackageEnvironment,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_std_source::{LIBRARY, OUTPUT, add_standard_defaults};
use std::collections::BTreeMap;

pub(crate) fn capture(name: &str, text: &str, output: bool) -> (SourceSnapshot, FileId) {
    let (input, root) = capture_authored(name, text, output);
    (
        include_foundation(input, &Default::default()).unwrap(),
        root,
    )
}

// Tests that add a package must do so before projecting foundation imports.
fn capture_authored(name: &str, text: &str, output: bool) -> (SourceSnapshot, FileId) {
    let modules = LIBRARY.modules().chain(OUTPUT.modules().filter(|_| output));
    let mut packages = BTreeMap::new();
    let mut documents: Vec<_> = modules
        .map(|(package, module)| {
            let identity = package.identity(module).unwrap();
            packages.entry(identity.package().clone()).or_default();
            let name = format!(
                "{}.kgr",
                namespaces::source_module(&identity).replace("::", "/")
            );
            CapturedSource {
                key: name.clone(),
                display_name: name,
                module: identity,
                text: packaged_text(module.text),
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
