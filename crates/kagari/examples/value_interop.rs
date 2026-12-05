//! Convert authored DTOs and retain an Opaque payload across the Rust boundary.
#[path = "support/authored.rs"]
mod authored;
#[path = "support/nominal.rs"]
mod nominal;

use kagari::{
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
};
use kagari_common::identity::DefinitionKind;
use kagari_contract::declarations::module::ModuleDecl as NativeModuleDecl;
use kagari_derive::KagariValue;
use kagari_runtime::native::{
    payload::Opaque, storage::NativeStorage, typed::NativeContext, types::TypeRef,
};
use kagari_source::package::PackageEnvironment;
use nominal::{Authored, AuthoredNominal};

kagari_runtime::native_data! { struct Config { multiplier: i32 } }

#[derive(KagariValue)]
struct Request {
    damage: i32,
    config: Opaque<Config>,
}

impl AuthoredNominal for Request {
    const MODULE: &'static str = "damage";
    const NAME: &'static str = "Request";
    const KIND: DefinitionKind = DefinitionKind::Struct;
}

#[derive(Debug, PartialEq, KagariValue)]
#[kagari(name = "Damage")]
struct Response {
    amount: i32,
}

impl AuthoredNominal for Response {
    const MODULE: &'static str = "damage";
    const NAME: &'static str = "Damage";
    const KIND: DefinitionKind = DefinitionKind::Struct;
}

#[derive(Debug, PartialEq, KagariValue)]
enum Outcome {
    Empty,
    Applied(Authored<Response>),
}

impl AuthoredNominal for Outcome {
    const MODULE: &'static str = "damage";
    const NAME: &'static str = "Outcome";
    const KIND: DefinitionKind = DefinitionKind::Enum;
}

fn main() {
    let cancel = Default::default();
    let owner = authored::module("game", &["damage"]);
    let declarations =
        [
            ModuleDecl::from_source(owner.clone(), include_str!("value_interop/provider.kgr"))
                .unwrap(),
        ];
    let mut bindings = NativeBindings::new(&declarations[0]);
    bindings
        .bind_storage("Config", NativeStorage::data::<Config>())
        .unwrap();
    bindings
        .bind(
            NativeTarget::Function { name: "process" },
            |cx: &mut NativeContext<'_>, (Authored(request),): (Authored<Request>,)| {
                let multiplier = request.config.read(cx, |config| Ok(config.multiplier))?;
                Ok(Authored(Outcome::Applied(Authored(Response {
                    amount: request.damage * multiplier,
                }))))
            },
        )
        .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_and_providers(
            None,
            &declarations,
            PackageEnvironment::new([(owner.package().clone(), Default::default())].into())
                .unwrap(),
            vec![bindings],
            Default::default(),
            &cancel,
        )
        .unwrap();
    let engine = builder.build().unwrap();
    let client = authored::module("value-client", &[]);
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), Default::default()),
            (
                client.package().clone(),
                authored::depends_on([("game", owner.package())]),
            ),
        ]
        .into(),
    )
    .unwrap();
    let (source, file) = authored::capture(
        &client,
        include_str!("value_interop/script.kgr"),
        &declarations,
        packages,
        &cancel,
    )
    .unwrap();
    let source = engine
        .prepare_snapshot(source, [client.package()], &cancel)
        .unwrap();
    let checked = engine.compile_snapshot(source, file, &cancel).unwrap();
    let program = engine.prepare(&checked, Default::default()).unwrap();

    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    let selected = runtime.select_program(&loaded).unwrap();
    let provider = engine
        .native_installation()
        .executable_modules()
        .iter()
        .find(|module| module.identity == owner)
        .unwrap();
    let config = provider
        .native_storage
        .iter()
        .find(|entry| entry.definition.name == "Config")
        .unwrap();
    let mut config_owner = NativeModuleDecl::new(provider.identity.clone());
    config_owner.types.push(config.definition.clone());
    let config = TypeRef::from_module(&config_owner, "Config").unwrap();
    let descriptor = runtime
        .bind_native_type::<Config>(&loaded.root(), &config, &[])
        .unwrap();
    let config = descriptor
        .create(
            &mut NativeContext::new(&mut runtime, &selected).unwrap(),
            Config { multiplier: 2 },
        )
        .unwrap();
    let Authored(result): Authored<Outcome> = runtime
        .execute_typed(
            &loaded,
            "run",
            (Authored(Request { damage: 20, config }),),
            &context,
        )
        .unwrap();
    assert_eq!(result, Outcome::Applied(Authored(Response { amount: 40 })));
    println!("{result:?}");
}
