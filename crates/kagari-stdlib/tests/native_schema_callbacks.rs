//! A typed Native callback copies record data while retaining nested Native identity.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_derive::KagariValue;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{
    Converted, Managed, ManagedOutput, ManagedType, NamedRecord, NativeCtx, NativeFault, NativeFn,
    NativeRef, NativeRoot, NativeTarget, Parameter, RecordSchema, RuntimeLimits, ValueRoot, typed,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};

use super::{install, product};

kagari_runtime::native_data! { struct Shared { len: u64 } }

impl ManagedType for Shared {
    const TARGET: NativeTarget = NativeTarget::new("example", &["record"], "Shared");
}

#[derive(KagariValue)]
#[kagari(name = "Packet")]
struct Fields {
    hp: i32,
    shared: NativeRoot<Shared>,
}

struct PacketSchema;

impl RecordSchema for PacketSchema {
    fn declaration() -> DefinitionId {
        type_id(DefinitionKind::Struct, "Packet")
    }
}

type Packet = NamedRecord<PacketSchema, Fields>;

fn owner() -> ModuleIdentity {
    ModuleIdentity::new("example", ["record"]).unwrap()
}

fn type_id(kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(owner())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

struct Make;

impl NativeFn for Make {
    type Args = ();
    type Output = ManagedOutput<Shared>;

    fn call(cx: &mut NativeCtx<'_, '_>, (): ()) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Shared { len: 1 })
    }
}

struct Len;

impl NativeFn for Len {
    type Args = (Managed<Shared>,);
    type Output = u64;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (shared,): (NativeRef<'call, Managed<Shared>>,),
    ) -> Result<Self::Output, NativeFault> {
        Ok(cx.borrow(&shared)?.len)
    }
}

struct Update;

impl NativeFn for Update {
    type Args = (Managed<Converted<Packet>>,);
    type Output = ManagedOutput<Converted<Packet>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (packet,): (NativeRef<'call, Managed<Converted<Packet>>>,),
    ) -> Result<Self::Output, NativeFault> {
        let mut packet = cx.decode_value(&packet)?;
        packet.0.hp += 1;
        cx.edit_native(&packet.0.shared, |shared| shared.len += 1)?;
        for _ in 0..128 {
            cx.encode_value("force collection with admitted argument banks".to_owned())?;
        }
        cx.encode_value(packet)
    }
}

fn native(name: &str, params: Vec<(&str, Ty)>, result: Ty) -> NativeDeclaration {
    let declaration = binding_id(&owner(), name).unwrap();
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: name.to_owned(),
                params: params
                    .into_iter()
                    .map(|(name, ty)| Param {
                        name: name.into(),
                        ty,
                        mutable: false,
                    })
                    .collect(),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                return_type: result,
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            method_policy: Default::default(),
            host_policy: None,
        },
        declaration,
        concrete_result: None,
        callable_requirements: Vec::new(),
    }
}

#[test]
fn typed_native_callbacks_isolate_record_data_and_share_native_identity() {
    let cancel = CancellationToken::default();
    let shared = NativeRoot::<Shared>::ty();
    let packet = ValueRoot::<Packet>::ty();
    let [make, len, update] = [
        native("shared", vec![], shared.clone()),
        native(
            "len",
            vec![("shared", shared)],
            Ty::builtin(BuiltinType::U64),
        ),
        native("update", vec![("packet", packet.clone())], packet),
    ];
    let id = type_id(DefinitionKind::NativeType, "Shared");
    let provider = ExecutableModule {
        identity: owner(),
        native_declarations: vec![make.clone(), len.clone(), update.clone()],
        host_schemas: Vec::new(),
        host_fields: Vec::new(),
        native_storage: vec![TypeDeclaration {
            declaration: id.clone(),
            definition: TypeDef {
                name: "Shared".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
            },
        }],
    };
    let engine = install(Some(&provider), &cancel, |package| {
        package.bind_native_storage::<Shared>(&id)?;
        package.bind_derived_record::<PacketSchema, Fields>()?;
        package.bind_native(&make.declaration, typed::<Make>())?;
        package.bind_native(&len.declaration, typed::<Len>())?;
        package.bind_native(&update.declaration, typed::<Update>())
    })
    .unwrap();
    let verified = product(
        "record",
        include_str!("fixtures/native/record-packet-provider.kgr"),
        include_str!("fixtures/native/conversion-packet-identity.kgr"),
        Some(&provider),
        &cancel,
    );
    let linked = engine.link(verified, &cancel).unwrap();
    type ResultFields = (i32, i32, u64);
    let main = linked.bind::<(), ValueRoot<ResultFields>>("main").unwrap();
    let mut actor = linked.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    let output = actor.call_with_cancel(main, (), &cancel).unwrap();
    assert_eq!(
        actor
            .decode_value(&output, Default::default(), &cancel)
            .unwrap(),
        (7, 8, 2)
    );
}
