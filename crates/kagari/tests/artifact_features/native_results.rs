//! Link exact Rust Native result carriers through stripped interface adapters.

#[path = "native_results/members.rs"]
mod members;
use crate::patch::replacement;
use kagari::{
    CompileResult,
    engine::source::{CheckedModule, SourceSession, export},
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::{JitMode, engine::with_jit};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    program::CompactTarget,
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation, executable::ExecutableModule, native::NativeStorageLayout,
    reference::ReferenceAccess,
};
use kagari_runtime::{
    compact::{
        CompactProviders, Engine, HostPackage, InstallError, LinkError, Managed, ManagedOutput,
        ManagedType, MutableReceiver, NativeArray, NativeCtx, NativeFault, NativeFn,
        NativeLinkFault, NativeLoanFn, NativeNominalSchema, NativeRef, NativeStruct, NativeTarget,
        RuntimeLimits, TracedNative, typed,
    },
    error::RuntimeErrorKind,
    native_data,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding::option,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use rstest::rstest;
use std::{assert_matches, slice};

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
const ANSWER: &str = include_str!("../fixtures/embedding/native-results/answer.kgr");

native_data! { struct ScalarBox { value: i32 } }

impl ManagedType for ScalarBox {
    const TARGET: NativeTarget = NativeTarget::new("example", &["results"], "ScalarBox");
}

struct FactorySchema;

impl NativeNominalSchema for FactorySchema {
    const PACKAGE: &'static str = "example";
    const MODULE: &'static [&'static str] = &["results"];
    const NAME: &'static str = "Maker";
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
    const TARGET: NativeTarget = NativeTarget::new("example", &["results"], "ArrayBox");
}

struct PayloadSchema;

impl NativeNominalSchema for PayloadSchema {
    const PACKAGE: &'static str = "example";
    const MODULE: &'static [&'static str] = &["results"];
    const NAME: &'static str = "Payload";
}

struct RecordBoxType;

impl ManagedType for RecordBoxType {
    const TARGET: NativeTarget = NativeTarget::new("example", &["results"], "RecordBox");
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

struct Answer;

impl NativeFn for Answer {
    type Args = ();
    type Output = ManagedOutput<ScalarBox>;

    fn call(cx: &mut NativeCtx<'_, '_>, (): ()) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(ScalarBox { value: 42 })
    }
}

struct Wrong;

impl NativeFn for Wrong {
    type Args = ();
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        panic!("an incompatible result must be rejected before execution")
    }
}

fn child(owner: &DefinitionId, kind: DefinitionKind, name: &str) -> DefinitionId {
    owner.child(kind, name, 0).unwrap()
}

fn storage(root: &DefinitionId, name: &str) -> TypeDeclaration {
    TypeDeclaration {
        declaration: child(root, DefinitionKind::NativeType, name),
        definition: TypeDef {
            name: name.into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    }
}

fn nominal(declaration: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    }
}

fn native(
    id: DefinitionId,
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
                generic_params: vec![],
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
    let item = child(&root, DefinitionKind::Trait, "Item");
    let structure =
        |name| Ty::structure(nominal(child(&root, DefinitionKind::Struct, name), vec![]));
    let scalar = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(scalar.clone()));
    let record = structure("Payload");
    let boxes = ["ScalarBox", "ArrayBox", "RecordBox"].map(|name| storage(&root, name));
    let [scalar_box, array_box, record_box] = boxes
        .each_ref()
        .map(|decl| Ty::native_object(nominal(decl.declaration.clone(), vec![])));
    let method = |index, name| {
        let owner = root.child(DefinitionKind::Impl, "", index).unwrap();
        child(&owner, DefinitionKind::Method, name)
    };
    let value = |index, receiver: &Ty, result: &Ty| {
        native(
            method(index, "value"),
            vec![("self", receiver.clone())],
            result.clone(),
            None,
        )
    };
    let interface = |ty: &Ty| Ty::interface(nominal(item.clone(), vec![ty.clone()]));
    let singleton = |name, ty: &Ty, boxed: &Ty| {
        native(
            child(&root, DefinitionKind::Function, name),
            vec![("value", ty.clone())],
            interface(ty),
            Some(boxed.clone()),
        )
    };
    let maker = |name, ty: &Ty, boxed: &Ty| {
        native(
            method(3, name),
            vec![("self", structure("Maker")), ("value", ty.clone())],
            interface(ty),
            Some(boxed.clone()),
        )
    };
    ExecutableModule {
        identity,
        native_declarations: vec![
            value(0, &scalar_box, &scalar),
            value(1, &array_box, &array),
            value(2, &record_box, &record),
            singleton("singleton", &scalar, &scalar_box),
            singleton("singleton_array", &array, &array_box),
            maker("scalar", &scalar, &scalar_box),
            maker("array", &array, &array_box),
            maker("record", &record, &record_box),
            native(
                child(&root, DefinitionKind::Function, "answer"),
                vec![],
                interface(&scalar),
                Some(scalar_box),
            ),
        ],
        native_storage: boxes.into(),
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn engine(provider: &ExecutableModule, cancel: &CancellationToken) -> Engine {
    install::<Answer>(provider, cancel).unwrap()
}

fn install<A: NativeFn>(
    provider: &ExecutableModule,
    cancel: &CancellationToken,
) -> Result<Engine, InstallError> {
    let providers = CompactProviders::core(cancel).unwrap();
    let (engine, ()) = HostPackage::install_with_providers(
        providers,
        slice::from_ref(provider),
        cancel,
        |host| {
            let [scalar, array, record] = provider.native_storage.as_slice() else {
                panic!("expected three closed storage declarations");
            };
            host.bind_native_storage::<ScalarBox>(&scalar.declaration)?;
            host.bind_native_storage::<ArrayBox>(&array.declaration)?;
            host.bind_native_storage::<RecordBox>(&record.declaration)?;
            let [
                value,
                array_value,
                record_value,
                singleton,
                singleton_array,
                make_scalar,
                make_array,
                make_record,
                answer,
            ] = provider.native_declarations.as_slice()
            else {
                panic!("unexpected result provider declarations");
            };
            host.bind_native(&value.declaration, typed::<Value>())?;
            host.bind_native(&array_value.declaration, typed::<ArrayValue>())?;
            host.bind_native(&record_value.declaration, typed::<RecordValue>())?;
            host.bind_native(&singleton.declaration, typed::<Singleton>())?;
            host.bind_native(&singleton_array.declaration, typed::<ArraySingleton>())?;
            host.bind_native(&make_scalar.declaration, typed::<FactoryOne>())?;
            host.bind_native(&make_array.declaration, typed::<FactoryArray>())?;
            host.bind_native(&make_record.declaration, typed::<FactoryRecord>())?;
            host.bind_native(&answer.declaration, typed::<A>())
        },
    )?;
    Ok(engine)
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

fn assert_result_adapter(
    product: &VerifiedCompactProgram,
    provider: &ExecutableModule,
    callable: &str,
    storage: &str,
) {
    let declared = provider
        .native_declarations
        .iter()
        .find(|decl| decl.declaration.name() == Some(callable))
        .unwrap();
    let program = product.program();
    let import = program
        .modules
        .iter()
        .flat_map(|module| &module.native_imports)
        .find(|import| import.instance.declaration == declared.declaration)
        .unwrap_or_else(|| panic!("missing Native result import for {callable}"));
    assert!(import.instance.arguments.is_empty());
    assert_eq!(
        import.signature.result,
        declared.function.signature.return_type
    );
    let adapter = import.result_adapter.as_ref().unwrap();
    let root = DefinitionId::root(provider.identity.clone()).unwrap();
    let receiver = Ty::native_object(nominal(
        child(&root, DefinitionKind::NativeType, storage),
        vec![],
    ));
    let owner = &program.modules[adapter.owner.index()];
    assert_eq!(owner.identity, provider.identity);
    let table = owner.vtables[adapter.index as usize].definition().unwrap();
    assert_eq!(table.receiver, receiver);
    assert_eq!(Ty::interface(table.view.clone()), import.signature.result);
    let [CompactTarget::Native(slot)] = table.targets.as_slice() else {
        panic!("expected the Native Item::value slot for {storage}");
    };
    let value = &program.modules[slot.owner.index()].native_imports[slot.index as usize];
    assert_eq!(value.instance.module(), &provider.identity);
    assert_eq!(value.instance.declaration.name(), Some("value"));
    assert!(
        provider
            .native_declarations
            .iter()
            .any(|d| d.declaration == value.instance.declaration
                && d.function.signature.params[0].ty == receiver)
    );
    assert_eq!(value.signature.params, [receiver]);
    assert_eq!(
        value.signature.result,
        *import.signature.params.last().unwrap()
    );
}

#[rstest]
#[case::function(SCALAR, &[("singleton", "ScalarBox")])]
#[case::inherited_default(INHERITED, &[("scalar", "ScalarBox")])]
#[case::array_function(ARRAY_FUNCTION, &[("singleton_array", "ArrayBox")])]
#[case::array_method(ARRAY_METHOD, &[("array", "ArrayBox")])]
#[case::distinct_nominal_results(DISTINCT_NOMINAL, &[("scalar", "ScalarBox"), ("record", "RecordBox")])]
fn concrete_native_results_construct_declared_interfaces(
    #[case] source: &str,
    #[case] adapters: &[(&str, &str)],
) {
    let cancel = CancellationToken::default();
    let provider = evidence();
    let product = product(source, &provider, &cancel);
    let index = product
        .program()
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("run"))
        .unwrap();
    let (patch, owners) = replacement(product.program(), index, &cancel);
    for &(callable, storage) in adapters {
        assert_result_adapter(&product, &provider, callable, storage);
    }
    let engine = engine(&provider, &cancel);
    let program = engine.link(product, &cancel).unwrap().into_shared();
    let run = program.bind::<(), i32>("run").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 1024,
        ..Default::default()
    });
    for _ in 0..32 {
        assert_eq!(actor.call_with_cancel(run, (), &cancel).unwrap(), 42);
    }
    let mut other = program.runtime(Default::default());
    assert_eq!(other.call_with_cancel(run, (), &cancel).unwrap(), 42);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let update = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, &cancel)
        .unwrap();
    program.publish(update).unwrap();
    assert_eq!(actor.call_with_cancel(run, (), &cancel).unwrap(), 42);
    assert_eq!(other.call_with_cancel(run, (), &cancel).unwrap(), 42);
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
fn installation_and_link_reject_incompatible_native_results() {
    let cancel = CancellationToken::default();
    let provider = evidence();
    let decoded = product(ANSWER, &provider, &cancel);
    let answer = child(
        &DefinitionId::root(provider.identity.clone()).unwrap(),
        DefinitionKind::Function,
        "answer",
    );
    assert!(matches!(
        install::<Wrong>(&provider, &cancel),
        Err(InstallError::Native { declaration, source: NativeLinkFault::Mismatch }) if declaration == answer
    ));

    // The scalar adapter is valid for this installation, but not for the
    // independently decoded client expecting an Item<i32> backed by ScalarBox.
    let mut incompatible = provider.clone();
    let result = incompatible
        .native_declarations
        .iter_mut()
        .find(|decl| decl.declaration == answer)
        .unwrap();
    result.function.signature.return_type = Ty::builtin(BuiltinType::I32);
    result.concrete_result = None;
    let engine = install::<Wrong>(&incompatible, &cancel).unwrap();
    assert!(matches!(engine.link(decoded, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch }) if declaration == answer));
    let valid = engine
        .link(product(SCALAR, &provider, &cancel), &cancel)
        .unwrap();
    let run = valid.bind::<(), i32>("run").unwrap();
    assert_eq!(
        valid
            .runtime(Default::default())
            .call_with_cancel(run, (), &cancel)
            .unwrap(),
        42
    );
}

fn scalar_answer(ty: BuiltinType) -> ExecutableModule {
    let mut provider = evidence();
    let answer = provider
        .native_declarations
        .iter_mut()
        .find(|decl| decl.declaration.name() == Some("answer"))
        .unwrap();
    answer.concrete_result = Some(Ty::builtin(ty));
    provider
}

struct Flag;

impl NativeFn for Flag {
    type Args = ();
    type Output = bool;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<bool, NativeFault> {
        Ok(true)
    }
}

#[test]
fn native_scalar_result_enters_a_script_interface_method() {
    let cancel = CancellationToken::default();
    let provider = scalar_answer(BuiltinType::Bool);
    let decoded = product(ANSWER, &provider, &cancel);
    let engine = install::<Flag>(&provider, &cancel).unwrap();
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    let engine = with_jit(engine, JitMode::Eager).unwrap();
    let program = engine.link(decoded, &cancel).unwrap();
    let run = program.bind::<(), i32>("run").unwrap();
    // Only the interface box is charged. A scalar has no separate
    // managed allocation and cannot bypass admission for the box.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16,
        ..Default::default()
    });
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(run, (), &cancel).unwrap(), 42);
    let frames = actor.take_backend_observation().unwrap();
    let native = cfg!(all(feature = "jit", not(target_family = "wasm")));
    assert_eq!(
        (frames.interpreted, frames.jit, frames.aot),
        if native { (0, 1, 0) } else { (2, 0, 0) }
    );
    let mut short = program.runtime(RuntimeLimits {
        max_heap_bytes: 15,
        ..Default::default()
    });
    let error = short.call_with_cancel(run, (), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
}

#[test]
fn native_registration_rejects_an_unimplemented_result_interface() {
    let cancel = CancellationToken::default();
    let provider = scalar_answer(BuiltinType::I32);
    let error = artifact(ANSWER, provider, &cancel).err().unwrap();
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
        .iter_mut()
        .flat_map(|module| &mut module.native_imports)
        .find(|import| {
            import.instance.declaration.name() == Some("singleton")
                && import.instance.module() == &provider.identity
        })
        .unwrap()
        .result_adapter
        .as_mut()
        .unwrap();
    selected.index = u32::MAX;
    assert_matches!(
        VerifiedCompactProgram::new(changed, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "expected dispatch definition",
            ..
        }
    );
}

struct OpenCursor;

impl NativeFn for OpenCursor {
    type Args = (Managed<FactoryValue>,);
    type Output = ManagedOutput<ScalarBox>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (_,): (NativeRef<'call, Managed<FactoryValue>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(ScalarBox { value: 20 })
    }
}

struct PullCursor;

impl NativeLoanFn for PullCursor {
    type Receiver = MutableReceiver<ScalarBox>;
    type Args = ();
    type Output = Option<i32>;

    fn call(
        _: &CancellationToken,
        cursor: &mut ScalarBox,
        (): (),
    ) -> Result<Self::Output, NativeFault> {
        let current = cursor.value;
        if current > 22 {
            return Ok(None);
        }
        cursor.value += 2;
        Ok(Some(current))
    }
}

#[test]
fn native_iteration_returns_its_declared_cursor_across_a_dynamic_parent() {
    let cancel = CancellationToken::default();
    let identity = ModuleIdentity::new("example", ["results"]).unwrap();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let maker = Ty::structure(nominal(
        child(&root, DefinitionKind::Struct, "Maker"),
        vec![],
    ));
    let storage = storage(&root, "ScalarBox");
    let cursor = Ty::native_object(nominal(storage.declaration.clone(), vec![]));
    let method = |index, name| {
        let owner = root.child(DefinitionKind::Impl, "", index).unwrap();
        child(&owner, DefinitionKind::Method, name)
    };
    let open = method(0, "iter");
    let pull = method(1, "next");
    let mut next = native(
        pull.clone(),
        vec![("self", cursor.clone())],
        option(Ty::builtin(BuiltinType::I32)),
        None,
    );
    next.function.method_policy.receiver_access = Some(ReferenceAccess::Mutable);
    let provider = ExecutableModule {
        identity,
        native_declarations: vec![
            native(open.clone(), vec![("self", maker)], cursor, None),
            next,
        ],
        native_storage: vec![storage],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let (_, checked) = authored_client(
        CLIENT,
        include_str!("../fixtures/embedding/native-results/cursor-client.kgr"),
        include_str!("../fixtures/embedding/native-results/cursor-provider.kgr"),
        provider.clone(),
        &cancel,
    )
    .unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |host| {
            host.bind_native_storage::<ScalarBox>(&provider.native_storage[0].declaration)?;
            host.bind_native(&open, typed::<OpenCursor>())?;
            host.bind_native_loan::<PullCursor>(&pull)
        },
    )
    .unwrap();
    let (image, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    for id in [open, pull] {
        let import = image
            .program()
            .modules
            .iter()
            .flat_map(|m| &m.native_imports)
            .find(|import| import.instance.declaration == id)
            .unwrap();
        assert!(import.result_adapter.is_none());
    }
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    let engine = with_jit(engine, JitMode::Eager).unwrap();
    let program = engine.link(image, &cancel).unwrap();
    let run = program.bind::<(), i32>("run").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    assert_eq!(actor.call_with_cancel(run, (), &cancel).unwrap(), 42);
    assert_eq!(
        actor.jit_entries() > 0,
        cfg!(all(feature = "jit", not(target_family = "wasm")))
    );
}
