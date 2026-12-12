//! Link exact Rust Native result carriers through stripped interface adapters.

#[path = "native_results/members.rs"]
mod members;
use kagari::{
    CompileResult,
    engine::source::{CheckedModule, SourceSession, export},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation, executable::ExecutableModule, native::NativeStorageLayout,
};
use kagari_runtime::{
    compact::{
        CompactProviders, Engine, HostPackage, Limits, LinkError, Managed, ManagedOutput,
        ManagedType, NativeArray, NativeCtx, NativeFault, NativeFn, NativeLinkFault,
        NativeNominalSchema, NativeRef, NativeStruct, NativeTarget, TracedNative, typed,
    },
    native_data,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};
use rstest::rstest;
use std::slice;

const CLIENT: &str = "native-results-client";
const PROVIDER: &str = include_str!("../fixtures/embedding/native-results/provider.kgr");
const SCALAR: &str = include_str!("../fixtures/embedding/native-results/singleton-scalar.kgr");
const INHERITED: &str =
    include_str!("../fixtures/embedding/native-results/generic-scalar-interface.kgr");
const ARRAY_FUNCTION: &str =
    include_str!("../fixtures/embedding/native-results/nested-array-function.kgr");
const ARRAY_METHOD: &str =
    include_str!("../fixtures/embedding/native-results/nested-array-method.kgr");
const DISTINCT_NOMINAL: &str =
    include_str!("../fixtures/embedding/native-results/distinct-nominal-results.kgr");
const WRONG: &str = include_str!("../fixtures/embedding/native-results/wrong-result.kgr");

native_data! { struct ScalarBox { value: i32 } }

impl ManagedType for ScalarBox {
    const TARGET: NativeTarget = NativeTarget::new("example", &["results"], "Box");

    fn type_arguments() -> Vec<Ty> {
        vec![Ty::builtin(BuiltinType::I32)]
    }
}

struct FactorySchema;

impl NativeNominalSchema for FactorySchema {
    const PACKAGE: &'static str = CLIENT;
    const MODULE: &'static [&'static str] = &[];
    const NAME: &'static str = "F";
}

type FactoryValue = NativeStruct<FactorySchema>;

struct Value;

impl NativeFn for Value {
    type Args = (Managed<ScalarBox>,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (receiver,): (NativeRef<'call, Managed<ScalarBox>>,),
    ) -> Result<i32, NativeFault> {
        Ok(cx.borrow(&receiver)?.value)
    }
}

struct Singleton;

impl NativeFn for Singleton {
    type Args = (i32,);
    type Output = ManagedOutput<ScalarBox>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): (i32,)) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(ScalarBox { value })
    }
}

struct FactoryOne;

impl NativeFn for FactoryOne {
    type Args = (Managed<FactoryValue>, i32);
    type Output = ManagedOutput<ScalarBox>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (_, value): (NativeRef<'call, Managed<FactoryValue>>, i32),
    ) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(ScalarBox { value })
    }
}

struct ArrayBoxType;

impl ManagedType for ArrayBoxType {
    const TARGET: NativeTarget = ScalarBox::TARGET;

    fn type_arguments() -> Vec<Ty> {
        vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))]
    }
}

struct PayloadSchema;

impl NativeNominalSchema for PayloadSchema {
    const PACKAGE: &'static str = CLIENT;
    const MODULE: &'static [&'static str] = &[];
    const NAME: &'static str = "Payload";
}

struct RecordBoxType;

impl ManagedType for RecordBoxType {
    const TARGET: NativeTarget = ScalarBox::TARGET;

    fn type_arguments() -> Vec<Ty> {
        let root = DefinitionId::root(ModuleIdentity::root(CLIENT)).unwrap();
        vec![Ty::structure(NominalTy {
            declaration: child(&root, DefinitionKind::Struct, "Payload"),
            arguments: vec![],
            associated_types: Default::default(),
        })]
    }
}

type Array = NativeArray<i32>;
type Record = NativeStruct<PayloadSchema>;
type ArrayBox = TracedNative<ArrayBoxType, Array>;
type RecordBox = TracedNative<RecordBoxType, Record>;

macro_rules! reference_callbacks {
    ($child:ty, $storage:ty, $value:ident, $one:ident) => {
        struct $value;

        impl NativeFn for $value {
            type Args = (Managed<$storage>,);
            type Output = ManagedOutput<$child>;

            fn call<'call>(
                cx: &mut NativeCtx<'call, '_>,
                (receiver,): (NativeRef<'call, Managed<$storage>>,),
            ) -> Result<Self::Output, NativeFault> {
                cx.return_traced_field(&receiver)
            }
        }

        struct $one;

        impl NativeFn for $one {
            type Args = (Managed<FactoryValue>, Managed<$child>);
            type Output = ManagedOutput<$storage>;

            fn call<'call>(
                cx: &mut NativeCtx<'call, '_>,
                (_, value): (
                    NativeRef<'call, Managed<FactoryValue>>,
                    NativeRef<'call, Managed<$child>>,
                ),
            ) -> Result<Self::Output, NativeFault> {
                cx.alloc_traced_field(&value)
            }
        }
    };
}

reference_callbacks!(Array, ArrayBox, ArrayValue, FactoryArray);
reference_callbacks!(Record, RecordBox, RecordValue, FactoryRecord);

struct ArraySingleton;

impl NativeFn for ArraySingleton {
    type Args = (Managed<Array>,);
    type Output = ManagedOutput<ArrayBox>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (value,): (NativeRef<'call, Managed<Array>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.alloc_traced_field(&value)
    }
}

struct Wrong;

impl NativeFn for Wrong {
    type Args = ();
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        panic!("a wrong Rust return carrier must be rejected at link time")
    }
}

fn child(owner: &DefinitionId, kind: DefinitionKind, name: &str) -> DefinitionId {
    owner.child(kind, name, 0).unwrap()
}

fn generic(owner: &DefinitionId) -> GenericParam {
    GenericParam {
        owner: owner.clone().into(),
        position: 0,
    }
}

fn applied(declaration: &DefinitionId, argument: Ty) -> NominalTy {
    NominalTy {
        declaration: declaration.clone(),
        arguments: vec![argument],
        associated_types: Default::default(),
    }
}

fn native(
    id: DefinitionId,
    generic_params: Vec<GenericParam>,
    params: Vec<(&str, Ty)>,
    result: Ty,
    concrete_result: Option<Ty>,
) -> NativeDeclaration {
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: id.name().unwrap().into(),
                params: params
                    .into_iter()
                    .map(|(name, ty)| Param {
                        name: name.into(),
                        ty,
                        mutable: false,
                    })
                    .collect(),
                return_type: result,
                generic_params,
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(id.clone()),
            method_policy: Default::default(),
            host_policy: None,
        },
        declaration: id,
        concrete_result,
        callable_requirements: vec![],
    }
}

fn evidence() -> ExecutableModule {
    let identity = ModuleIdentity::new("example", ["results"]).unwrap();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let boxed = child(&root, DefinitionKind::NativeType, "Box");
    let item = child(&root, DefinitionKind::Trait, "Item");
    let implementation = child(&root, DefinitionKind::Impl, "");
    let factory = child(&root, DefinitionKind::Trait, "Factory");
    let value = child(&implementation, DefinitionKind::Method, "value");
    let singleton = child(&root, DefinitionKind::Function, "singleton");
    let wrong = child(&root, DefinitionKind::Function, "wrong");
    let one = child(&factory, DefinitionKind::Method, "one");

    let payload = Ty::parameter(generic(&implementation));
    let boxed_payload = |payload| Ty::native_object(applied(&boxed, payload));
    let item_interface = |payload| Ty::interface(applied(&item, payload));
    let singleton_generic = generic(&singleton);
    let singleton_payload = Ty::parameter(singleton_generic.clone());
    let one_generic = generic(&one);
    let one_payload = Ty::parameter(one_generic.clone());
    let scalar = Ty::builtin(BuiltinType::I32);
    ExecutableModule {
        identity,
        native_declarations: vec![
            native(
                value,
                vec![generic(&implementation)],
                vec![("self", boxed_payload(payload.clone()))],
                payload,
                None,
            ),
            native(
                singleton,
                vec![singleton_generic],
                vec![("value", singleton_payload.clone())],
                item_interface(singleton_payload.clone()),
                Some(boxed_payload(singleton_payload)),
            ),
            native(
                wrong,
                vec![],
                vec![],
                item_interface(scalar.clone()),
                Some(boxed_payload(scalar)),
            ),
            native(
                one,
                vec![one_generic],
                vec![
                    ("self", Ty::self_type(factory)),
                    ("value", one_payload.clone()),
                ],
                item_interface(one_payload.clone()),
                Some(boxed_payload(one_payload)),
            ),
        ],
        native_storage: vec![TypeDeclaration {
            definition: TypeDef {
                name: "Box".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![generic(&boxed)],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
            declaration: boxed,
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn engine(provider: &ExecutableModule, cancel: &CancellationToken) -> Engine {
    let providers = CompactProviders::core(cancel).unwrap();
    let (engine, ()) =
        HostPackage::install_with_providers(providers, slice::from_ref(provider), cancel, |host| {
            let declarations = &provider.native_declarations;
            let storage = &provider.native_storage[0].declaration;
            host.bind_native_storage::<ScalarBox>(storage)?;
            host.bind_native_storage::<ArrayBox>(storage)?;
            host.bind_native_storage::<RecordBox>(storage)?;
            host.bind_native(&declarations[0].declaration, typed::<Value>())?;
            host.bind_native(&declarations[0].declaration, typed::<ArrayValue>())?;
            host.bind_native(&declarations[0].declaration, typed::<RecordValue>())?;
            host.bind_native(&declarations[1].declaration, typed::<Singleton>())?;
            host.bind_native(&declarations[1].declaration, typed::<ArraySingleton>())?;
            host.bind_native(&declarations[2].declaration, typed::<Wrong>())?;
            host.bind_native(&declarations[3].declaration, typed::<FactoryOne>())?;
            host.bind_native(&declarations[3].declaration, typed::<FactoryArray>())?;
            host.bind_native(&declarations[3].declaration, typed::<FactoryRecord>())
        })
        .unwrap();
    engine
}

fn artifact(
    source: &str,
    provider: ExecutableModule,
    cancel: &CancellationToken,
) -> CompileResult<CompactArtifact> {
    let (_, checked) = authored_client(CLIENT, source, PROVIDER, provider, cancel)?;
    export(&checked, Default::default())
}

fn authored_client(
    client_package: &str,
    source: &str,
    provider_text: &str,
    provider: ExecutableModule,
    cancel: &CancellationToken,
) -> CompileResult<(SourceSession, CheckedModule)> {
    let client = ModuleIdentity::root(client_package);
    let packages = PackageEnvironment::new(
        [
            (provider.identity.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("example".into(), provider.identity.package().clone())]
                        .into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |owner: &ModuleIdentity, source: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: format!("memory://{owner}.kgr"),
                    display_name: format!("{owner}.kgr"),
                    module: owner.clone(),
                    text: source.into(),
                }],
                packages.clone(),
                cancel,
            )
            .unwrap()
    };
    let provider_source = capture(&provider.identity, provider_text);
    let sources = capture(&client, source);
    let entry = sources.module(&client).unwrap().id();
    let session = SourceSession::core(None, cancel)?.with_providers(
        provider_source,
        vec![provider],
        cancel,
    )?;
    let checked = session.compile_snapshot(sources, entry, cancel)?;
    Ok((session, checked))
}

fn product(
    source: &str,
    provider: &ExecutableModule,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let bytes = artifact(source, provider.clone(), cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let decoded = CompactArtifact::from_bytes(&bytes, cancel).unwrap();
    assert!(decoded.source_package().is_none());
    decoded.into_parts().0
}

#[rstest]
#[case::function(SCALAR, "singleton")]
#[case::inherited_default(INHERITED, "one")]
#[case::array_function(ARRAY_FUNCTION, "singleton")]
#[case::array_method(ARRAY_METHOD, "one")]
#[case::distinct_nominal_results(DISTINCT_NOMINAL, "one")]
fn concrete_native_results_construct_declared_interfaces(
    #[case] source: &str,
    #[case] callable: &str,
) {
    let cancel = CancellationToken::default();
    let provider = evidence();
    let product = product(source, &provider, &cancel);
    let successor = product.program().clone();
    assert!(
        product
            .program()
            .modules
            .iter()
            .any(|module| module.native_imports.iter().any(|import| import
                .instance
                .declaration
                .name()
                == Some(callable)
                && import.result_adapter.is_some()))
    );
    let engine = engine(&provider, &cancel);
    let program = engine.link(product, &cancel).unwrap().into_shared();
    let run = program.bind::<(), i32>("run").unwrap();
    let mut actor = program.runtime(Limits {
        max_heap_bytes: 1024,
        ..Default::default()
    });
    for _ in 0..32 {
        assert_eq!(actor.call(run, (), &cancel).unwrap(), 42);
    }
    let mut other = program.runtime(Default::default());
    assert_eq!(other.call(run, (), &cancel).unwrap(), 42);
    let update = program.prepare_update(successor, &cancel).unwrap();
    program.publish(update).unwrap();
    assert_eq!(actor.call(run, (), &cancel).unwrap(), 42);
    assert_eq!(other.call(run, (), &cancel).unwrap(), 42);
}

#[test]
fn reflected_interface_uses_the_installed_native_member() {
    let cancel = CancellationToken::default();
    let provider = evidence();
    let engine = engine(&provider, &cancel);
    let program = engine
        .link(product(SCALAR, &provider, &cancel), &cancel)
        .unwrap();
    let boxed = program.bind_interface_func::<()>("boxed").unwrap();
    let mut actor = program.runtime(Default::default());
    let item = actor.call_interface_func(&boxed, (), &cancel).unwrap();
    let value = program
        .bind_interface_method::<(), i32>(&item, "value")
        .unwrap();
    assert_eq!(
        actor
            .call_interface_method(&item, &value, (), &cancel)
            .unwrap(),
        42
    );
}

#[test]
fn typed_link_rejects_the_wrong_rust_result_carrier() {
    let cancel = CancellationToken::default();
    let provider = evidence();
    let wrong = &provider.native_declarations[2].declaration;
    let engine = engine(&provider, &cancel);
    let error = engine.link(product(WRONG, &provider, &cancel), &cancel);
    let Err(LinkError::NativeImport {
        declaration,
        source,
    }) = error
    else {
        panic!(
            "expected wrong Rust result carrier to fail linking: {:?}",
            error.err()
        );
    };
    assert_eq!(declaration, *wrong);
    assert_eq!(source, NativeLinkFault::Mismatch);
    let valid = engine
        .link(product(SCALAR, &provider, &cancel), &cancel)
        .unwrap();
    let run = valid.bind::<(), i32>("run").unwrap();
    assert_eq!(
        valid
            .runtime(Default::default())
            .call(run, (), &cancel)
            .unwrap(),
        42
    );
}

#[test]
fn native_registration_rejects_an_unimplemented_result_interface() {
    let cancel = CancellationToken::default();
    let mut provider = evidence();
    provider.native_declarations[2].concrete_result = Some(Ty::builtin(BuiltinType::I32));
    let error = artifact(WRONG, provider, &cancel).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("Native callable requirements or concrete result are not proven"),
        "{error}"
    );
}

#[test]
fn stripped_native_result_adapter_requires_its_exact_physical_table() {
    let cancel = CancellationToken::default();
    let provider = evidence();
    let original = product(SCALAR, &provider, &cancel);
    let mut changed = original.program().clone();
    let selected = changed
        .modules
        .iter()
        .flat_map(|module| &module.native_imports)
        .find_map(|import| import.result_adapter.as_ref())
        .unwrap()
        .implementation
        .clone();
    let owner = changed
        .modules
        .iter_mut()
        .find(|module| &module.identity == selected.key.module())
        .unwrap();
    let before = owner.vtables.len();
    owner.vtables.retain(|table| table.application != selected);
    assert_eq!(owner.vtables.len() + 1, before);
    assert_eq!(
        VerifiedCompactProgram::new(changed, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("missing native result adapter vtable")
    );
}
