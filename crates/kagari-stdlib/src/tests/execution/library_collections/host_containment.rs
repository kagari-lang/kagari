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
};
use kagari_runtime::{
    compact::{Declared, HostDeclaration, HostPackage, HostRoot},
    error::RuntimeErrorKind,
};
use std::{iter, slice};

struct Ticket<const MAP: bool>;

impl<const MAP: bool> Ticket<MAP> {
    const FILE: &'static str = if MAP {
        "hash-host-containment.kgr"
    } else {
        "vec-host-containment.kgr"
    };
}

impl<const MAP: bool> HostDeclaration for Ticket<MAP> {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::single_file(Self::FILE))
            .unwrap()
            .child(DefinitionKind::HostType, "Ticket", 0)
            .unwrap()
    }
}

#[test]
fn vec_and_fixed_array_move_managed_host_proxies() {
    check_storage::<false>(include_str!(
        "../../../../tests/fixtures/collections/vec-host-containment.kgr"
    ));
}

#[test]
fn hash_map_moves_tuple_wrapped_host_values_in_rows() {
    check_storage::<true>(include_str!(
        "../../../../tests/fixtures/collections/hash-host-containment.kgr"
    ));
}

fn check_storage<const MAP: bool>(text: &str) {
    let cancel = CancellationToken::default();
    let name = Ticket::<MAP>::FILE;
    let declaration = Ticket::<MAP>::declaration();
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
    let (engine, schema) = HostPackage::install_with_providers(
        portable::installation(Default::default(), &cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| package.bind_type::<u32>(&declaration),
    )
    .unwrap();
    let program = engine.link(product, &cancel).unwrap();
    let append = program
        .bind_scoped::<u32, (), i32>("append", &schema)
        .unwrap();
    let extract = program
        .bind::<(), HostRoot<Ticket<MAP>, Declared>>("extract")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.scope_host(&append, &mut 7, ()).unwrap(), 42);
    actor.collect_idle().unwrap();
    let replacement = actor
        .register_host_as::<Ticket<MAP>, _>(&schema, 19_u32)
        .unwrap();
    let Err(error) = actor.call(extract, ()) else {
        panic!("{name}: expired element acquired the replacement registration");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("stale Host capability"));
    actor.remove_host(&replacement).unwrap();
}
