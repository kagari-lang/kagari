//! Transport owned Serde DTOs through separately installed script schemas.
#[path = "support/compact_dto.rs"]
mod support;

use std::slice;

use kagari::HostPackage;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_derive::KagariSchema;
use kagari_exec::declarations::{TypeDefKind, executable::ExecutableModule};
use kagari_runtime::compact::{
    CompactProviders, Dto, DtoRoot, DtoSchema, Managed, ManagedOutput, NativeCtx, NativeFault,
    NativeFn, NativeRef, Parameter, SerdeDto, typed,
};
use kagari_types::{declaration::VariantDef, scalar::BuiltinType, ty::Ty};
use serde::{Deserialize, Serialize};

use support::{artifact, declaration, decode, field, process, schema};

#[derive(Serialize, Deserialize, KagariSchema)]
#[serde(rename = "DamageRequest", rename_all = "camelCase")]
struct Request {
    target_id: i64,
    damage: i32,
}

struct RequestSchema;

impl DtoSchema for RequestSchema {
    fn declaration() -> DefinitionId {
        declaration("serde", DefinitionKind::Struct, "DamageRequest")
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
enum DamageResult {
    Applied(i64, i32),
    Rejected(String),
}

struct ResultSchema;

impl DtoSchema for ResultSchema {
    fn declaration() -> DefinitionId {
        declaration("serde", DefinitionKind::Enum, "DamageResult")
    }
}

type Input = SerdeDto<RequestSchema, Request>;
type Output = SerdeDto<ResultSchema, DamageResult>;

struct Process;

impl NativeFn for Process {
    type Args = (Managed<Dto<Input>>,);
    type Output = ManagedOutput<Dto<Output>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (request,): (NativeRef<'call, Managed<Dto<Input>>>,),
    ) -> Result<Self::Output, NativeFault> {
        let Request { target_id, damage } = cx.decode_dto(&request)?.0;
        let outcome = if damage < 0 {
            DamageResult::Rejected("negative damage".into())
        } else {
            DamageResult::Applied(target_id, damage)
        };
        cx.encode_dto(Output::new(outcome))
    }
}

fn main() {
    let cancel = CancellationToken::default();
    let mut request = schema(RequestSchema::declaration(), TypeDefKind::Struct);
    let mut outcome = schema(ResultSchema::declaration(), TypeDefKind::Enum);
    let i64_ty = Ty::builtin(BuiltinType::I64);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    request.definition.fields = vec![
        field("targetId", i64_ty.clone()),
        field("damage", i32_ty.clone()),
    ];
    outcome.definition.variants = [
        ("Applied", vec![i64_ty, i32_ty]),
        ("Rejected", vec![Ty::builtin(BuiltinType::String)]),
    ]
    .into_iter()
    .map(|(name, payload)| VariantDef {
        name: name.into(),
        payload,
        reports_failure: false,
        shape: Default::default(),
    })
    .collect();
    let owner = request.declaration.module().clone();
    let process = process(&owner, DtoRoot::<Input>::ty(), DtoRoot::<Output>::ty());
    let provider = ExecutableModule {
        identity: owner,
        native_declarations: vec![process.clone()],
        native_storage: Vec::new(),
        host_schemas: Vec::new(),
        host_fields: Vec::new(),
    };
    let bytes = artifact(
        &provider,
        include_str!("serde_interop/provider.kgr"),
        include_str!("serde_interop/script.kgr"),
        &cancel,
    );
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            package.bind_dto::<RequestSchema>(request)?;
            package.bind_dto::<ResultSchema>(outcome)?;
            package.bind_native(&process.declaration, typed::<Process>())
        },
    )
    .unwrap();
    let program = engine.link(decode(&bytes, &cancel), &cancel).unwrap();
    let call = program
        .bind::<(DtoRoot<Input>,), DtoRoot<Output>>("run")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    for (damage, expected) in [
        (20, DamageResult::Applied(7, 20)),
        (-1, DamageResult::Rejected("negative damage".into())),
    ] {
        let value = Input::new(Request {
            target_id: 7,
            damage,
        });
        let input = actor
            .encode_dto(value, Default::default(), &cancel)
            .unwrap();
        let output = actor.call(call, (&input,), &cancel).unwrap();
        let result = actor
            .decode_dto(&output, Default::default(), &cancel)
            .unwrap()
            .0;
        assert_eq!(result, expected);
        println!("{result:?}");
    }
}
