use crate::{
    authored_standard, portable,
    tests::execution::common::{cold_compact_artifact, compile_compact_with_providers},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    native::is_foundation_provider,
};
use kagari_runtime::compact::{HostPackage, LinkError, NativeLinkFault, NativeStorageFault};
use std::{iter, slice};

#[test]
fn vec_rejects_tuple_wrapped_host_buffer_elements_at_link_time() {
    assert_host_rejected(
        "vec-host-containment.kgr",
        include_str!("../../../../tests/fixtures/collections/vec-host-containment.kgr"),
    );
}

#[test]
fn hash_map_rejects_tuple_wrapped_host_values_in_rows_at_link_time() {
    // Link separately: a direct Buffer<tuple> rejection must not mask HashRow<K, V>.
    assert_host_rejected(
        "hash-host-containment.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-host-containment.kgr"),
    );
}

fn assert_host_rejected(name: &str, text: &str) {
    let cancel = CancellationToken::default();
    let declaration = DefinitionId::root(ModuleIdentity::single_file(name))
        .unwrap()
        .child(DefinitionKind::HostType, "Ticket", 0)
        .unwrap();
    let provider = ExecutableModule {
        identity: declaration.module().clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: declaration.clone(),
            definition: TypeDef {
                name: "Ticket".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_fields: vec![],
    };
    let (source, root) = authored_standard::capture(name, text, false);
    let evidence = portable::evidence(&cancel)
        .unwrap()
        .iter()
        .chain(iter::once(&provider));
    let draft = compile_compact_with_providers(source, root, evidence, &cancel);
    let product = cold_compact_artifact(draft, &cancel);
    let (engine, _) = HostPackage::install_with_providers(
        portable::installation(Default::default(), &cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| package.bind_type::<u32>(&declaration),
    )
    .unwrap();
    let Err(error) = engine.link(product, &cancel) else {
        panic!("{name}: a tuple-wrapped Host capability was admitted into collection storage");
    };
    assert!(
        matches!(&error, LinkError::NativeImport {
            declaration,
            source: NativeLinkFault::Storage(NativeStorageFault::UnsupportedBufferElement),
        } if declaration.module() == &ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap()
            && is_foundation_provider(declaration)),
        "{error:?}"
    );
}
