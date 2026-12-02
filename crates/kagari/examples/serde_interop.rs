//! Use Serde DTOs with an authored Kagari schema, without exposing Rust methods or object IDs.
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
use kagari_derive::KagariSchema;
use kagari_runtime::native::{serde::Serde, typed::NativeContext};
use kagari_source::package::PackageEnvironment;
use nominal::{Authored, AuthoredNominal};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, KagariSchema)]
#[serde(rename = "DamageRequest", rename_all = "camelCase")]
struct Request {
    target_id: i64,
    damage: i32,
}

impl AuthoredNominal for Serde<Request> {
    const MODULE: &'static str = "serde";
    const NAME: &'static str = "DamageRequest";
    const KIND: DefinitionKind = DefinitionKind::Struct;
}

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
enum DamageResult {
    Applied(i64, i32),
    Rejected(String),
}

impl AuthoredNominal for Serde<DamageResult> {
    const MODULE: &'static str = "serde";
    const NAME: &'static str = "DamageResult";
    const KIND: DefinitionKind = DefinitionKind::Enum;
}

fn main() {
    let cancel = Default::default();
    let owner = authored::module("game", &["serde"]);
    let declarations =
        [
            ModuleDecl::from_source(owner.clone(), include_str!("serde_interop/provider.kgr"))
                .unwrap(),
        ];
    let mut bindings = NativeBindings::new(&declarations[0]);
    bindings
        .bind(
            NativeTarget::Function { name: "process" },
            |_: &mut NativeContext<'_>,
             (Authored(Serde(request)),): (Authored<Serde<Request>>,)| {
                Ok(Authored(Serde(if request.damage < 0 {
                    DamageResult::Rejected("negative damage".into())
                } else {
                    DamageResult::Applied(request.target_id, request.damage)
                })))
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
    let client = authored::module("serde-client", &[]);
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
        include_str!("serde_interop/script.kgr"),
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
    for (damage, expected) in [
        (20, DamageResult::Applied(7, 20)),
        (-1, DamageResult::Rejected("negative damage".into())),
    ] {
        let Authored(Serde(result)): Authored<Serde<DamageResult>> = runtime
            .execute_typed(
                &loaded,
                "run",
                (Authored(Serde(Request {
                    target_id: 7,
                    damage,
                })),),
                &context,
            )
            .unwrap();
        assert_eq!(result, expected);
        println!("{result:?}");
    }
}
