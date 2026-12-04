use crate::{
    analysis::AnalysisDatabase, declarations::DeclarationId, program::exports::TypeExport,
    tests::with_foundation_sources,
};
use kagari_common::identity::ModuleIdentity;
use kagari_core_source::packaged_modules;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_std_source::packaged_modules as standard_modules;

#[test]
fn std_facades_export_the_authored_core_owner() {
    let standard = standard_modules();
    let cancel = Default::default();
    for (module, name) in [("cmp", "PartialEq"), ("future", "Future")] {
        let identity = ModuleIdentity::new("kagari-std", [module]).unwrap();
        let facade = standard
            .iter()
            .find(|m| m.module_identity() == &identity)
            .unwrap();
        let authored = packaged_modules()
            .iter()
            .find(|m| m.module_identity() == &ModuleIdentity::new("kagari-core", [module]).unwrap())
            .unwrap();
        let mut documents = SourceDatabase::default();
        let path = format!("std/{module}.kgr");
        documents.bind_module(&path, identity.clone()).unwrap();
        let root = documents
            .set(&path, facade.text().into(), SourceLayer::Base)
            .unwrap();
        let snapshot = AnalysisDatabase::default()
            .snapshot(with_foundation_sources(documents.snapshot()), &cancel)
            .unwrap();
        let checked = snapshot.check_program(root, &cancel).unwrap();
        let TypeExport::Declaration(ref target) =
            checked.exports().namespaces()[&identity].types[name]
        else {
            panic!("expected canonical type export")
        };
        let loc = snapshot
            .declaration(&DeclarationId::Definition(target.clone()))
            .unwrap()
            .source_location()
            .unwrap();
        assert_eq!(loc.file, authored.id());
        assert_eq!(&authored.text()[loc.range.start..loc.range.end], name);
    }
}
