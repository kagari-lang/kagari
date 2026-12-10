use std::{cmp::Ordering, slice};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::program::{CompactProgram, ConstantOperand};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    native_import::binding_id,
    updates::limits::UpdateError,
};
use kagari_runtime::{
    compact::{
        CompactProviders, Engine, GenericCtx, GenericLane, GenericNativeFn, GenericOutput,
        GenericParam, GenericResult, HostPackage, Limits, LinkError, NativeFault, NativeTarget,
        Runtime, StringRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    language::binding::option_declaration,
    scalar::BuiltinType,
    ty::{GenericParam as TypeParameter, NominalTy, Ty},
};

use crate::{
    authored_fixture::native_decl,
    compact_fixture::{compile_fixture, compile_fixture_with_demands, stripped_product},
};

const A: &str = include_str!("../fixtures/providers/external-ordered-a.kgr");
const B: &str = include_str!("../fixtures/providers/external-ordered-b.kgr");
const C: &str = include_str!("../fixtures/providers/external-ordered-c.kgr");
const OLD_LITERAL: &str = "Alice from A 🦀";
const PACKAGE: &str = "external-ordered";
const OWNER: GenericParam = GenericParam::Managed {
    target: NativeTarget::new(PACKAGE, &[], "Ordered"),
    arguments: &[0],
};
const KEY: GenericParam = GenericParam::Builtin(BuiltinType::I32);
const ELEMENT: GenericParam = GenericParam::TypeParam(0);

type Payload = ();

struct Empty;

impl GenericNativeFn for Empty {
    const PARAMETERS: &'static [GenericParam] = &[];
    const RESULT: GenericResult = GenericResult::Value(OWNER);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        Ok(GenericOutput::Value(cx.alloc(())?))
    }
}

struct Insert;

impl GenericNativeFn for Insert {
    const PARAMETERS: &'static [GenericParam] = &[OWNER, KEY, ELEMENT];
    const RESULT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let owner = cx.arg(0)?;
        let key = cx.arg(1)?;
        let value = cx.arg(2)?;
        let number = cx.read_scalar::<i32>(&key)?;
        let keys = cx.lane(&owner, 0)?;
        let values = cx.lane(&owner, 1)?;
        let len = cx.len::<Payload>(&owner, keys)?;
        let mut index = len;
        while index > 0 {
            let previous = cx.get::<Payload>(&owner, keys, index - 1)?;
            match cx.read_scalar::<i32>(&previous)?.cmp(&number) {
                Ordering::Less => break,
                Ordering::Equal => {
                    cx.set::<Payload>(&owner, values, index - 1, &value)?;
                    return Ok(GenericOutput::Value(cx.scalar(())?));
                }
                Ordering::Greater => index -= 1,
            }
        }

        if len == cx.capacity::<Payload>(&owner, keys)? {
            cx.resize::<Payload>(&owner, &[(keys, len + 1), (values, len + 1)])?;
        }
        cx.push_row::<Payload, _>(&owner, [(keys, &key), (values, &value)])?;
        for position in (index..len).rev() {
            cx.swap::<Payload>(&owner, keys, position, position + 1)?;
            cx.swap::<Payload>(&owner, values, position, position + 1)?;
        }
        Ok(GenericOutput::Value(cx.scalar(())?))
    }
}

struct TakeLargest;

impl GenericNativeFn for TakeLargest {
    const PARAMETERS: &'static [GenericParam] = &[OWNER];
    const RESULT: GenericResult = GenericResult::Option(ELEMENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let owner = cx.arg(0)?;
        let keys = cx.lane(&owner, 0)?;
        let values = cx.lane(&owner, 1)?;
        let len = cx.len::<Payload>(&owner, keys)?;
        if len == 0 {
            return Ok(GenericOutput::Option(None));
        }

        let value = cx.get::<Payload>(&owner, values, len - 1)?;
        cx.mark_structural::<Payload>(&owner)?;
        cx.truncate::<Payload>(&owner, keys, len - 1)?;
        cx.truncate::<Payload>(&owner, values, len - 1)?;
        Ok(GenericOutput::Option(Some(value)))
    }
}

#[test]
fn ordered_native_lanes_survive_publication_and_collection() {
    let cancel = CancellationToken::default();
    let provider = declarations();
    let a = compile_fixture(source(A, &provider), Some(&provider), &[], &cancel);
    assert!(contains_old_literal(&a));
    let shared = install(&provider, &cancel)
        .link(stripped_product(a, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let mut actor = shared.runtime(Limits {
        max_heap_bytes: 8 * 1024,
        ..Limits::default()
    });
    let step = shared.bind::<(), StringRoot>("step").unwrap();
    let assert_step = |actor: &mut Runtime, expected| {
        let result = actor.call(step, (), &cancel).unwrap();
        assert_eq!(actor.string(&result).unwrap(), expected);
    };
    assert_step(&mut actor, "A: staged");

    // B keeps the static's type but has no current Ordered<String> Native calls.
    let plain_b = compile_fixture(source(B, &provider), Some(&provider), &[], &cancel);
    assert!(!has_string_import(&plain_b));
    let Err(error) = shared.prepare_update(plain_b, &cancel) else {
        panic!("B without the required String imports must not stage");
    };
    assert!(
        matches!(&error, LinkError::RetainedDemand(UpdateError::MissingNative(instance))
            if instance.declaration.module() == &provider.identity
                && instance.arguments == [Ty::builtin(BuiltinType::String)]),
        "{error:?}"
    );

    let prepare = |text| {
        shared.prepare_update_with::<LinkError>(&cancel, |demands, headers| {
            let draft = compile_fixture_with_demands(
                source(text, &provider),
                Some(&provider),
                &[],
                Some((demands, headers)),
                &cancel,
            );
            assert!(!contains_old_literal(&draft));
            assert!(has_string_import(&draft));
            Ok(stripped_product(draft, &cancel))
        })
    };
    // Stage both successors against A before publishing either one.
    let next = prepare(B).unwrap();
    let stale = prepare(C).unwrap();
    shared.publish(next).unwrap();
    assert_eq!(
        shared.publish(stale).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_step(&mut actor, "B: 90");

    // The actor has adopted B and the test holds no A program or executable value.
    // Actual CodeLease destruction is not observable through the facade.
    collect_under_quota(&mut actor, &cancel);

    shared.publish(prepare(C).unwrap()).unwrap();
    assert_step(&mut actor, "C: highest|replacement|Alice from A 🦀|empty");
}

fn collect_under_quota(actor: &mut Runtime, cancel: &CancellationToken) {
    let ballast = actor.root_string(&"b".repeat(6 * 1024), cancel).unwrap();
    let pressure = "p".repeat(4 * 1024);
    let Err(error) = actor.root_string(&pressure, cancel) else {
        panic!("both live Strings must not fit in the 8 KiB heap");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    drop(ballast);
    // Success needs a collection while the old Ordered<String> is actor-static.
    let result = actor.root_string(&pressure, cancel).unwrap();
    assert_eq!(actor.string(&result).unwrap(), pressure);
}

fn source(text: &str, provider: &ExecutableModule) -> SourceFile {
    SourceFile::new_in_module("external-ordered.kgr", text, provider.identity.clone()).unwrap()
}

fn contains_old_literal(draft: &CompactProgram) -> bool {
    draft.modules.iter().any(|module| {
        module.constants.iter().any(|constant| {
            matches!(&constant.value, ConstantOperand::Str(text) if text.as_str() == OLD_LITERAL)
        })
    })
}

fn has_string_import(draft: &CompactProgram) -> bool {
    let module = &draft.modules[draft.root.index()];
    module.native_imports.iter().any(|import| {
        import.instance.declaration.module() == &module.identity
            && import.instance.arguments == [Ty::builtin(BuiltinType::String)]
    })
}

fn install(provider: &ExecutableModule, cancel: &CancellationToken) -> Engine {
    let id = |name| binding_id(&provider.identity, name).unwrap();
    HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(provider),
        cancel,
        |package| {
            package.bind_generic_storage::<Payload>(
                &provider.native_storage[0].declaration,
                &[
                    GenericLane::Scalar(BuiltinType::I32),
                    GenericLane::TypeParam(0),
                ],
            )?;
            package.bind_generic_native::<Empty>(&id("empty"))?;
            package.bind_generic_native::<Insert>(&id("insert"))?;
            package.bind_generic_native::<TakeLargest>(&id("take_largest"))
        },
    )
    .unwrap()
    .0
}

fn declarations() -> ExecutableModule {
    let identity = ModuleIdentity::root(PACKAGE);
    let storage = DefinitionId::root(identity.clone())
        .and_then(|root| root.child(DefinitionKind::NativeType, "Ordered", 0))
        .unwrap();
    let parameter = |owner: &DefinitionId| TypeParameter {
        owner: owner.clone().into(),
        position: 0,
    };
    let declaration = |name, signature: fn(Ty, Ty) -> _| {
        let id = binding_id(&identity, name).unwrap();
        let generic = parameter(&id);
        let element = generic.as_type();
        let items = Ty::native_object(NominalTy {
            declaration: storage.clone(),
            arguments: vec![element.clone()],
            associated_types: Default::default(),
        });
        let (params, result) = signature(items, element);
        let mut decl = native_decl(id, params, result);
        decl.function.signature.generic_params.push(generic);
        decl
    };
    let empty = declaration("empty", |items, _| (vec![], items));
    let insert = declaration("insert", |items, item| {
        (
            vec![
                ("items", items),
                ("key", Ty::builtin(BuiltinType::I32)),
                ("value", item),
            ],
            Ty::builtin(BuiltinType::Unit),
        )
    });
    let take_largest = declaration("take_largest", |items, item| {
        let option = Ty::enumeration(NominalTy {
            declaration: option_declaration(),
            arguments: vec![item],
            associated_types: Default::default(),
        });
        (vec![("items", items)], option)
    });
    ExecutableModule {
        identity,
        native_declarations: vec![empty, insert, take_largest],
        native_storage: vec![TypeDeclaration {
            declaration: storage.clone(),
            definition: TypeDef {
                name: "Ordered".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![parameter(&storage)],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}
