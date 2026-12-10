mod tree;

use std::slice;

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

use self::tree::{REJECTED_SPLIT, Tree};

const A: &str = include_str!("../fixtures/providers/external-ordered-a.kgr");
const B: &str = include_str!("../fixtures/providers/external-ordered-b.kgr");
const C: &str = include_str!("../fixtures/providers/external-ordered-c.kgr");
const SPLITS: &str = include_str!("../fixtures/providers/external-ordered-tree.kgr");
const OLD_LITERAL: &str = "Alice from A 🦀";
const PACKAGE: &str = "external-ordered";
const OWNER: GenericParam = GenericParam::Managed {
    target: NativeTarget::new(PACKAGE, &[], "Ordered"),
    arguments: &[0],
};
const KEY: GenericParam = GenericParam::Builtin(BuiltinType::I32);
const ELEMENT: GenericParam = GenericParam::TypeParam(0);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);

struct Empty;

impl GenericNativeFn for Empty {
    const PARAMETERS: &'static [GenericParam] = &[];
    const RESULT: GenericResult = GenericResult::Value(OWNER);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        Ok(GenericOutput::Value(cx.alloc(())?))
    }
}

struct Insert<const REJECT_SPLIT: bool>;

impl<const REJECT_SPLIT: bool> GenericNativeFn for Insert<REJECT_SPLIT> {
    const PARAMETERS: &'static [GenericParam] = &[OWNER, KEY, ELEMENT];
    const RESULT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let tree = Tree::open(cx)?;
        let key = cx.arg(1)?;
        let value = cx.arg(2)?;
        tree.insert(cx, cx.read_scalar(&key)?, &value, REJECT_SPLIT)?;
        Ok(GenericOutput::Value(cx.scalar(())?))
    }
}

struct Get;

impl GenericNativeFn for Get {
    const PARAMETERS: &'static [GenericParam] = &[OWNER, KEY];
    const RESULT: GenericResult = GenericResult::Option(ELEMENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let tree = Tree::open(cx)?;
        let key = cx.arg(1)?;
        Ok(GenericOutput::Option(tree.get(cx, cx.read_scalar(&key)?)?))
    }
}

struct KeyAt;

impl GenericNativeFn for KeyAt {
    const PARAMETERS: &'static [GenericParam] = &[OWNER, U64];
    const RESULT: GenericResult = GenericResult::Option(KEY);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let tree = Tree::open(cx)?;
        let rank = cx.arg(1)?;
        let Ok(rank) = usize::try_from(cx.read_scalar::<u64>(&rank)?) else {
            return Ok(GenericOutput::Option(None));
        };
        let key = tree.key_at(cx, rank)?;
        Ok(GenericOutput::Option(
            key.map(|key| cx.scalar(key)).transpose()?,
        ))
    }
}

struct Len;

impl GenericNativeFn for Len {
    const PARAMETERS: &'static [GenericParam] = &[OWNER];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let tree = Tree::open(cx)?;
        Ok(GenericOutput::Value(cx.scalar(tree.len as u64)?))
    }
}

struct NodesAtDepth;

impl GenericNativeFn for NodesAtDepth {
    const PARAMETERS: &'static [GenericParam] = &[OWNER, U64];
    const RESULT: GenericResult = GenericResult::Value(U64);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let tree = Tree::open(cx)?;
        let depth = cx.arg(1)?;
        let count = tree.nodes_at_depth(cx, cx.read_scalar(&depth)?)?;
        Ok(GenericOutput::Value(cx.scalar(count)?))
    }
}

struct TakeLargest;

impl GenericNativeFn for TakeLargest {
    const PARAMETERS: &'static [GenericParam] = &[OWNER];
    const RESULT: GenericResult = GenericResult::Option(ELEMENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        Ok(GenericOutput::Option(Tree::open(cx)?.take_largest(cx)?))
    }
}

#[test]
fn ordered_native_tree_splits_and_rolls_back_staged_rebuild() {
    const BEFORE: &str = "-10=v-10/1;20=v20/1;25=v25/1;30=v30/1;32=v32/1;35=v35/1;40=v40/1;50=v50/1;60=v60/1;70=v70/1;";
    const AFTER: &str = "-10=v-10/1;20=v20/1;25=v25/1;30=v30/2;32=v32/1;35=v35/1;40=v40/1;50=v50/1;60=v60/1;70=v70/1;80=v80/1;";

    let cancel = CancellationToken::default();
    let provider = declarations(Witness::Splits);
    let draft = compile_fixture(source(SPLITS, &provider), Some(&provider), &[], &cancel);
    let shared = install(&provider, &cancel)
        .link(stripped_product(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let mut actor = shared.runtime(Limits {
        max_heap_bytes: 8 * 1024,
        ..Limits::default()
    });
    let init = shared.bind::<(), ()>("init").unwrap();
    let put = shared.bind::<(i32, i32, bool), ()>("put").unwrap();
    let lookup = shared.bind::<(i32,), StringRoot>("lookup").unwrap();
    let traversal = shared.bind::<(), StringRoot>("traversal").unwrap();
    let length = shared.bind::<(), u64>("length").unwrap();
    let width = shared.bind::<(u64,), u64>("width").unwrap();
    let assert_widths = |actor: &mut Runtime, widths: &[u64]| {
        for (depth, expected) in widths.iter().enumerate() {
            assert_eq!(
                actor.call(width, (depth as u64,), &cancel).unwrap(),
                *expected,
                "depth {depth}"
            );
        }
    };
    let assert_lookup = |actor: &mut Runtime, key, expected| {
        let result = actor.call(lookup, (key,), &cancel).unwrap();
        assert_eq!(actor.string(&result).unwrap(), expected, "key {key}");
    };
    let assert_entries = |actor: &mut Runtime, count, expected| {
        assert_eq!(actor.call(length, (), &cancel).unwrap(), count);
        let result = actor.call(traversal, (), &cancel).unwrap();
        assert_eq!(actor.string(&result).unwrap(), expected);
    };
    let insert = |actor: &mut Runtime, keys: &[i32]| {
        for &key in keys {
            actor.call(put, (key, 1, false), &cancel).unwrap();
        }
    };

    actor.call(init, (), &cancel).unwrap();
    insert(&mut actor, &[30, -10, 20]);
    assert_widths(&mut actor, &[1, 0]);
    insert(&mut actor, &[40]);
    assert_widths(&mut actor, &[1, 2, 0]);
    insert(&mut actor, &[50, 60]);
    assert_widths(&mut actor, &[1, 3, 0]);
    insert(&mut actor, &[35, 25, 32, 70]);
    assert_widths(&mut actor, &[1, 4, 0]);
    assert_entries(&mut actor, 10, BEFORE);

    // Inserting 80 would split a leaf and its full parent (the root).
    let error = actor.call(put, (80, 1, true), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains(REJECTED_SPLIT), "{error}");
    assert_widths(&mut actor, &[1, 4, 0]);
    assert_entries(&mut actor, 10, BEFORE);
    assert_lookup(&mut actor, 80, "missing");
    assert_lookup(&mut actor, 40, "v40/1");
    assert_lookup(&mut actor, 70, "v70/1");

    insert(&mut actor, &[80]);
    assert_widths(&mut actor, &[1, 2, 5, 0]);
    assert_eq!(actor.call(length, (), &cancel).unwrap(), 11);
    assert_lookup(&mut actor, 30, "v30/1");
    actor.call(put, (30, 2, false), &cancel).unwrap();

    // All inserted Strings are freshly interpolated, and now reachable only
    // through the tree. Reclaim ballast before looking up or traversing them.
    collect_under_quota(&mut actor, &cancel);
    assert_widths(&mut actor, &[1, 2, 5, 0]);
    assert_entries(&mut actor, 11, AFTER);
    assert_lookup(&mut actor, 30, "v30/2");
    assert_lookup(&mut actor, 80, "v80/1");
    assert_lookup(&mut actor, 31, "missing");
}

#[test]
fn ordered_native_lanes_survive_publication_and_collection() {
    let cancel = CancellationToken::default();
    let provider = declarations(Witness::Reload);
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
    HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(provider),
        cancel,
        |package| {
            package.bind_generic_storage::<()>(
                &provider.native_storage[0].declaration,
                &[
                    GenericLane::Scalar(BuiltinType::U32),
                    GenericLane::TypeParam(0),
                ],
            )?;
            for declaration in &provider.native_declarations {
                let id = &declaration.declaration;
                match id.name().unwrap() {
                    "empty" => package.bind_generic_native::<Empty>(id),
                    "insert" => package.bind_generic_native::<Insert<false>>(id),
                    "insert_rejected_split" => package.bind_generic_native::<Insert<true>>(id),
                    "get" => package.bind_generic_native::<Get>(id),
                    "key_at" => package.bind_generic_native::<KeyAt>(id),
                    "len" => package.bind_generic_native::<Len>(id),
                    "nodes_at_depth" => package.bind_generic_native::<NodesAtDepth>(id),
                    "take_largest" => package.bind_generic_native::<TakeLargest>(id),
                    name => panic!("unexpected ordered provider binding {name}"),
                }?;
            }
            Ok(())
        },
    )
    .unwrap()
    .0
}

enum Witness {
    Splits,
    Reload,
}

fn declarations(witness: Witness) -> ExecutableModule {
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
    let insert_signature = |items, item| {
        (
            vec![
                ("items", items),
                ("key", Ty::builtin(BuiltinType::I32)),
                ("value", item),
            ],
            Ty::builtin(BuiltinType::Unit),
        )
    };
    let insert = declaration("insert", insert_signature);
    let rejected = declaration("insert_rejected_split", insert_signature);
    let get = declaration("get", |items, item| {
        (
            vec![("items", items), ("key", Ty::builtin(BuiltinType::I32))],
            option(item),
        )
    });
    let key_at = declaration("key_at", |items, _| {
        (
            vec![("items", items), ("rank", Ty::builtin(BuiltinType::U64))],
            option(Ty::builtin(BuiltinType::I32)),
        )
    });
    let len = declaration("len", |items, _| {
        (vec![("items", items)], Ty::builtin(BuiltinType::U64))
    });
    let nodes_at_depth = declaration("nodes_at_depth", |items, _| {
        (
            vec![("items", items), ("depth", Ty::builtin(BuiltinType::U64))],
            Ty::builtin(BuiltinType::U64),
        )
    });
    let take_largest = declaration("take_largest", |items, item| {
        (vec![("items", items)], option(item))
    });
    let mut native_declarations = vec![empty, insert];
    match witness {
        Witness::Splits => native_declarations.extend([rejected, get, key_at, len, nodes_at_depth]),
        Witness::Reload => native_declarations.push(take_largest),
    }
    ExecutableModule {
        identity,
        native_declarations,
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

fn option(item: Ty) -> Ty {
    Ty::enumeration(NominalTy {
        declaration: option_declaration(),
        arguments: vec![item],
        associated_types: Default::default(),
    })
}
