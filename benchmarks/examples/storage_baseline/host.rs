use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};
use kagari_runtime::compact::{Engine, HostDeclaration, HostPackage, HostSchema, Runtime};
use kagari_stdlib::portable;

struct Probe;

impl HostDeclaration for Probe {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("storage_probe"))
            .unwrap()
            .child(DefinitionKind::HostType, "Probe", 0)
            .unwrap()
    }
}

pub(super) fn install(
    registered: bool,
    cancel: &CancellationToken,
) -> (Engine, Option<Arc<HostSchema>>) {
    let providers = portable::installation(Default::default(), cancel).unwrap();
    if !registered {
        return (providers.into_engine(), None);
    }
    let id = Probe::declaration();
    let module = ExecutableModule {
        identity: id.module().clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_fields: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: id.clone(),
            definition: TypeDef {
                name: "Probe".into(),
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
    };
    let (engine, schema) =
        HostPackage::install_with_providers(providers, &[module], cancel, |package| {
            package.bind_type::<i32>(&id)
        })
        .unwrap();
    (engine, Some(schema))
}

pub(super) fn revoke(actor: &mut Runtime, schema: &Arc<HostSchema>) {
    let key = actor.register_host_as::<Probe, _>(schema, 42_i32).unwrap();
    let proxy = actor.root_host(&key).unwrap();
    actor.remove_host(&key).unwrap();
    assert!(actor.root_host(&key).is_err());
    drop(proxy);
}
