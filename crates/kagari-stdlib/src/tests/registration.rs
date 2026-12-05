//! Structured Runtime storage admission.
use kagari_runtime::native::{
    builder::ModuleBuilder, catalog::DeclarationCatalog, storage::NativeStorage,
};

kagari_runtime::native_data! { struct EmptyPayload {} }

#[test]
fn declaration_storage_binding_preserves_local_contract() {
    let catalog = DeclarationCatalog::default();
    let storage = NativeStorage::data::<EmptyPayload>();
    let mut module = ModuleBuilder::new("example::storage", &catalog).unwrap();
    let mut ty = module.define_type("Payload").unwrap();
    ty.native_storage(storage.clone()).unwrap();
    let payload = ty.finish().unwrap();
    let declaration = module.finish().unwrap().to_declaration();
    let builder = || {
        ModuleBuilder::from_declaration(declaration.clone(), &catalog, Default::default()).unwrap()
    };
    assert!(
        builder().finish().is_err(),
        "declarations alone cannot install payloads"
    );
    let mut module = builder();
    assert!(
        module
            .bind_storage(&payload, NativeStorage::task_scope())
            .is_err()
    );
    module.bind_storage(&payload, storage.clone()).unwrap();
    assert!(module.bind_storage(&payload, storage.clone()).is_err());
    module.finish().unwrap();
    let mut foreign = ModuleBuilder::new("example::foreign_storage", &catalog).unwrap();
    assert!(foreign.bind_storage(&payload, storage).is_err());
    foreign.finish().unwrap();
}
