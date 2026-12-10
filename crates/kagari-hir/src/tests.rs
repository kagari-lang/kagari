pub(crate) mod common;
mod lower;
mod storage;

use kagari_base::identity::ModuleIdentity;
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};

pub(crate) fn import_test_identity(name: &str) -> ModuleIdentity {
    ModuleIdentity::new("pkg", name.split("::")).unwrap()
}

pub(crate) fn insert_import_test_source(db: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    db.bind_module(&path, import_test_identity(name)).unwrap();
    db.set(&path, text.into(), SourceLayer::Base).unwrap()
}
