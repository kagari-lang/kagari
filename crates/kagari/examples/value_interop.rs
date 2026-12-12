//! Convert authored DTOs while preserving an installed Native payload identity.
#[path = "support/compact_dto.rs"]
mod support;

use std::slice;

use kagari::HostPackage;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_derive::KagariValue;
use kagari_exec::declarations::{
    TypeDefKind, executable::ExecutableModule, native::NativeStorageLayout,
};
use kagari_runtime::compact::{
    CompactProviders, Dto, DtoRoot, DtoSchema, LinkError, Managed, ManagedOutput, ManagedType,
    NamedDto, NativeCtx, NativeFault, NativeFn, NativeRef, NativeRoot, NativeTarget, Parameter,
    typed,
};
use kagari_types::{declaration::VariantDef, scalar::BuiltinType, ty::Ty};

use support::{artifact, declaration, decode, field, process, schema};

kagari_runtime::native_data! { struct Config { multiplier: i32 } }

impl ManagedType for Config {
    const TARGET: NativeTarget = NativeTarget::new("game", &["damage"], "Config");
}

#[derive(KagariValue)]
struct Request {
    damage: i32,
    config: NativeRoot<Config>,
}

struct RequestSchema;

impl DtoSchema for RequestSchema {
    fn declaration() -> DefinitionId {
        declaration("damage", DefinitionKind::Struct, "Request")
    }
}

#[derive(Debug, PartialEq, KagariValue)]
#[kagari(name = "Damage")]
struct Response {
    amount: i32,
}

#[derive(Debug, PartialEq)]
struct DamageSchema;

impl DtoSchema for DamageSchema {
    fn declaration() -> DefinitionId {
        declaration("damage", DefinitionKind::Struct, "Damage")
    }
}

#[derive(Debug, PartialEq, KagariValue)]
enum Outcome {
    Empty,
    Applied(NamedDto<DamageSchema, Response>),
}

struct OutcomeSchema;

impl DtoSchema for OutcomeSchema {
    fn declaration() -> DefinitionId {
        declaration("damage", DefinitionKind::Enum, "Outcome")
    }
}

type Input = NamedDto<RequestSchema, Request>;
type Output = NamedDto<OutcomeSchema, Outcome>;

struct Process;

impl NativeFn for Process {
    type Args = (Managed<Dto<Input>>,);
    type Output = ManagedOutput<Dto<Output>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (request,): (NativeRef<'call, Managed<Dto<Input>>>,),
    ) -> Result<Self::Output, NativeFault> {
        let Request { damage, config } = cx.decode_dto(&request)?.0;
        let multiplier = cx.read_native(&config, |config| config.multiplier)?;
        cx.encode_dto(Output::new(Outcome::Applied(NamedDto::new(Response {
            amount: damage * multiplier,
        }))))
    }
}

fn main() {
    let cancel = CancellationToken::default();
    let mut request = schema(RequestSchema::declaration(), TypeDefKind::Struct);
    let mut damage = schema(DamageSchema::declaration(), TypeDefKind::Struct);
    let mut outcome = schema(OutcomeSchema::declaration(), TypeDefKind::Enum);
    let config = schema(
        declaration("damage", DefinitionKind::NativeType, "Config"),
        TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
    );
    let i32_ty = Ty::builtin(BuiltinType::I32);
    request.definition.fields = vec![
        field("damage", i32_ty.clone()),
        field("config", NativeRoot::<Config>::ty()),
    ];
    damage.definition.fields = vec![field("amount", i32_ty)];
    outcome.definition.variants = [
        ("Empty", vec![]),
        (
            "Applied",
            vec![DtoRoot::<NamedDto<DamageSchema, Response>>::ty()],
        ),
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
        native_storage: vec![config.clone()],
        host_schemas: Vec::new(),
        host_fields: Vec::new(),
    };
    let bytes = artifact(
        &provider,
        include_str!("value_interop/provider.kgr"),
        include_str!("value_interop/script.kgr"),
        &cancel,
    );
    let install = |request| {
        HostPackage::install_with_providers(
            CompactProviders::core(&cancel).unwrap(),
            slice::from_ref(&provider),
            &cancel,
            |package| {
                package.bind_native_storage::<Config>(&config.declaration)?;
                package.bind_dto::<RequestSchema>(request)?;
                package.bind_dto::<DamageSchema>(damage.clone())?;
                package.bind_dto::<OutcomeSchema>(outcome.clone())?;
                package.bind_native(&process.declaration, typed::<Process>())
            },
        )
        .unwrap()
        .0
    };

    let mut incompatible = request.clone();
    incompatible.definition.fields[0].mutable = true;
    let rejected = install(incompatible).link(decode(&bytes, &cancel), &cancel);
    assert!(matches!(rejected, Err(LinkError::DtoSchema(id)) if id == request.declaration));

    let program = install(request)
        .link(decode(&bytes, &cancel), &cancel)
        .unwrap();
    let call = program
        .bind::<(DtoRoot<Input>,), DtoRoot<Output>>("run")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let config = actor
        .root_native(Config { multiplier: 2 }, &cancel)
        .unwrap();
    let input = actor
        .encode_dto(
            Input::new(Request { damage: 20, config }),
            Default::default(),
            &cancel,
        )
        .unwrap();
    let output = actor.call(call, (&input,), &cancel).unwrap();
    let result = actor
        .decode_dto(&output, Default::default(), &cancel)
        .unwrap()
        .0;
    assert_eq!(
        result,
        Outcome::Applied(NamedDto::new(Response { amount: 40 }))
    );
    println!("{result:?}");
}
