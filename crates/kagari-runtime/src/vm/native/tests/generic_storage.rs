use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use std::slice;

use crate::{
    api::{
        compact_fixture::{compile_fixture, stripped_product},
        engine::registration::{HostPackage, InstallError},
    },
    heap::storage::native::{NativeEdges, NativePayload},
    native::binding::{
        Managed, ManagedOutput, NativeFault, NativeFn, NativeRef, ReferenceType,
        storage::{NativeStorageFault, StorageType},
        typed,
    },
    native::managed::{ManagedType, NativeTarget},
    scalar::Scalar,
    vm::native::NativeCtx,
};

const URI: &str = "generic-storage.kgr";
const PACKAGE: &str = "generic-storage";

struct Counter<T>(T);

impl ManagedType for Counter<i32> {
    const TARGET: NativeTarget = NativeTarget::new(PACKAGE, &[], "Counter");
}

impl ManagedType for Counter<u64> {
    const TARGET: NativeTarget = NativeTarget::new(PACKAGE, &[], "WideCounter");
}

impl StorageType for Counter<i32> {}

impl StorageType for Counter<u64> {}

// SAFETY: a Compact Scalar has no managed edges.
unsafe impl<T: Scalar + Send> NativePayload for Counter<T> {
    const EDGES: Option<NativeEdges<Self>> = None;
}

struct Put<T>(T);

impl<T: Scalar + Send> NativeFn for Put<T>
where
    Counter<T>: ManagedType,
{
    type Args = (T,);
    type Output = ManagedOutput<Counter<T>>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): (T,)) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Counter(value))
    }
}

struct Get<T>(T);

impl<T: Scalar + Copy + Send> NativeFn for Get<T>
where
    Counter<T>: ManagedType,
{
    type Args = (Managed<Counter<T>>,);
    type Output = T;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (counter,): (NativeRef<'call, Managed<Counter<T>>>,),
    ) -> Result<T, NativeFault> {
        Ok(cx.borrow(&counter)?.0)
    }
}

fn declarations() -> ExecutableModule {
    let owner = ModuleIdentity::root(PACKAGE);
    let bind = |name, param: &str, input, output| {
        let id = binding_id(&owner, name).unwrap();
        NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: name.into(),
                    params: vec![Param {
                        name: param.into(),
                        ty: input,
                        mutable: false,
                    }],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: output,
                },
                implementation: CallableImplementation::Native(id),
                host_policy: None,
                method_policy: Default::default(),
            },
            callable_requirements: vec![],
            concrete_result: None,
        }
    };
    let storage = |target: NativeTarget| {
        let declaration = target.declaration();
        TypeDeclaration {
            definition: TypeDef {
                name: declaration.name().unwrap().into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
            declaration,
        }
    };
    let signed = Ty::builtin(BuiltinType::I32);
    let wide = Ty::builtin(BuiltinType::U64);
    ExecutableModule {
        native_declarations: vec![
            bind("put", "value", signed.clone(), Counter::<i32>::ty()),
            bind("get", "counter", Counter::<i32>::ty(), signed),
            bind("put_wide", "value", wide.clone(), Counter::<u64>::ty()),
            bind("get_wide", "counter", Counter::<u64>::ty(), wide),
        ],
        identity: owner,
        native_storage: vec![
            storage(Counter::<i32>::TARGET),
            storage(Counter::<u64>::TARGET),
        ],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[test]
fn source_free_native_storage_requires_each_concrete_payload() {
    let cancel = CancellationToken::default();
    let provider = declarations();
    let file = SourceFile::new_in_module(
        URI,
        include_str!("../../../../tests/fixtures/providers/generic-storage.kgr"),
        provider.identity.clone(),
    )
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let code = stripped_product(draft, &cancel);
    let put = binding_id(&provider.identity, "put").unwrap();
    let get = binding_id(&provider.identity, "get").unwrap();
    let put_wide = binding_id(&provider.identity, "put_wide").unwrap();
    let get_wide = binding_id(&provider.identity, "get_wide").unwrap();
    let engine = |wide| {
        HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
            package.bind_native_storage::<Counter<i32>>(&Counter::<i32>::TARGET.declaration())?;
            if wide {
                package
                    .bind_native_storage::<Counter<u64>>(&Counter::<u64>::TARGET.declaration())?;
            }
            package.bind_native(&put, typed::<Put<i32>>())?;
            package.bind_native(&put_wide, typed::<Put<u64>>())?;
            package.bind_native(&get, typed::<Get<i32>>())?;
            package.bind_native(&get_wide, typed::<Get<u64>>())
        })
    };
    assert!(matches!(
        engine(false),
        Err(InstallError::NativeStorage { declaration, source: NativeStorageFault::Missing })
            if declaration == Counter::<u64>::TARGET.declaration()
    ));
    let (engine, ()) = engine(true).unwrap();
    let program = engine.link(code, &cancel).unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
}
