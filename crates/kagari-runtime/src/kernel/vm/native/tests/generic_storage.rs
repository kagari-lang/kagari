use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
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
    ty::{GenericParam, NominalTy, Ty},
};
use std::slice;

use crate::{
    kernel::{
        api::{
            compact_fixture::{compile_fixture, stripped_product},
            engine::registration::HostPackage,
        },
        code::LinkError,
        heap::storage::native::{NativeEdges, NativePayload},
        native::binding::{
            Managed, ManagedOutput, NativeFault, NativeFn, NativeLinkFault, NativeRef,
        },
        scalar::Scalar,
        vm::native::NativeCtx,
    },
    native::managed::{ManagedType, NativeTarget},
};

const URI: &str = "generic-storage.kgr";
const TARGET: NativeTarget = NativeTarget::new("generic-storage", &[], "Counter");

fn counter_id() -> DefinitionId {
    TARGET.declaration()
}

fn counter(element: Ty) -> Ty {
    Ty::native_object(NominalTy {
        declaration: counter_id(),
        arguments: vec![element],
        associated_types: Default::default(),
    })
}

struct Counter<T>(T);

impl<T: Scalar> ManagedType for Counter<T> {
    const TARGET: NativeTarget = TARGET;

    fn type_arguments() -> Vec<Ty> {
        vec![Ty::builtin(T::TYPE)]
    }
}

// SAFETY: a Compact Scalar has no managed edges.
unsafe impl<T: Scalar + Send> NativePayload for Counter<T> {
    const EDGES: Option<NativeEdges<Self>> = None;
}

struct Put<T>(T);

impl<T: Scalar + Send> NativeFn for Put<T> {
    type Args = (T,);
    type Output = ManagedOutput<Counter<T>>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): (T,)) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Counter(value))
    }
}

struct Get<T>(T);

impl<T: Scalar + Copy + Send> NativeFn for Get<T> {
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
    let owner = counter_id().module().clone();
    let storage = counter_id();
    let bind = |name, value_to_native| {
        let id = binding_id(&owner, name).unwrap();
        let parameter = GenericParam {
            owner: id.clone().into(),
            position: 0,
        };
        let element = parameter.as_type();
        let application = counter(element.clone());
        let (input, output, param) = if value_to_native {
            (element, application, "value")
        } else {
            (application, element, "counter")
        };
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
                    generic_params: vec![parameter],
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
    ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![bind("put", true), bind("get", false)],
        native_storage: vec![TypeDeclaration {
            declaration: storage.clone(),
            definition: TypeDef {
                name: "Counter".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![GenericParam {
                    owner: storage.into(),
                    position: 0,
                }],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[test]
fn source_free_generic_native_storage_requires_each_exact_application() {
    let cancel = CancellationToken::default();
    let provider = declarations();
    let file = SourceFile::new_in_module(
        URI,
        include_str!("../../../../../tests/fixtures/providers/generic-storage.kgr"),
        provider.identity.clone(),
    )
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let code = || stripped_product(draft.clone(), &cancel);
    let put = binding_id(&provider.identity, "put").unwrap();
    let get = binding_id(&provider.identity, "get").unwrap();
    let storage = counter_id();
    let engine = |wide| {
        HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
            package.bind_native_storage::<Counter<i32>>(&storage)?;
            if wide {
                package.bind_native_storage::<Counter<u64>>(&storage)?;
            }
            package.bind_native::<Put<i32>>(&put)?;
            package.bind_native::<Put<u64>>(&put)?;
            package.bind_native::<Get<i32>>(&get)?;
            package.bind_native::<Get<u64>>(&get)
        })
        .unwrap()
        .0
    };
    let Err(error) = engine(false).link(code(), &cancel) else {
        panic!("installed Counter<i32> must not link as Counter<u64>");
    };
    assert!(
        matches!(&error, LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch } if declaration == &put || declaration == &get),
        "{error:?}"
    );
    let program = engine(true).link(code(), &cancel).unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
}
