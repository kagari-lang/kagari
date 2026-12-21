use std::slice;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation,
        program::{lower_changes, lower_program},
    },
};
use kagari_derive::{HostType, KagariType, NativeData};
use kagari_exec::declarations::{
    FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
    native::NativeStorageLayout,
    reference::ReferenceAccess,
};
use kagari_runtime::compact::{
    CompactProviders, HostPackage, InstallError, LinkError, ManagedOutput, MutableReceiver,
    NativeCtx, NativeFault, NativeFn, NativeLinkFault, NativeLoanFn, NativeTarget, RuntimeLimits,
    StringRoot, Update, typed,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

use crate::{
    api::compact_fixture::{fixture_view, foundation, stripped_product},
    code::tests::patch,
};

const PACKAGE: &str = "compact-composed-test";
const SCORE: NativeTarget = NativeTarget::new(PACKAGE, &[], "Score");
const URI: &str = "compact-kernel-composed-installation.kgr";
const SOURCE: &str =
    include_str!("../../../../../tests/fixtures/compact-kernel-composed-installation.kgr");

#[derive(HostType)]
struct Player {
    hp: i32,
    #[kagari(readonly)]
    label: String,
}

#[derive(Clone, Copy, Debug, NativeData, KagariType)]
#[kagari(target = SCORE)]
struct Score(i32);

struct MakeScore;

impl NativeFn for MakeScore {
    type Args = (i32,);
    type Output = ManagedOutput<Score>;

    fn call(cx: &mut NativeCtx<'_, '_>, (seed,): (i32,)) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Score(seed))
    }
}

struct Add;

impl NativeLoanFn for Add {
    type Receiver = MutableReceiver<Score>;
    type Args = (i32,);
    type Output = i32;

    fn call(
        _: &CancellationToken,
        score: &mut Score,
        (delta,): (i32,),
    ) -> Result<i32, NativeFault> {
        score.0 += delta;
        Ok(score.0)
    }
}

#[test]
fn bundled_native_and_custom_host_share_one_installation_across_publication() {
    let cancel = CancellationToken::default();
    let package = provider();
    let bundled = CompactProviders::core(&cancel).unwrap();
    let configure = |package_linker: &mut HostPackage<'_>| {
        let host = package_linker.bind_derived::<Player>(&package.host_schemas[0].declaration)?;
        package_linker.bind_native_storage::<Score>(&package.native_storage[0].declaration)?;
        package_linker.bind_native(
            &package.native_declarations[0].declaration,
            typed::<MakeScore>(),
        )?;
        package_linker.bind_native_loan::<Add>(&package.native_declarations[1].declaration)?;
        Ok(host)
    };
    let (engine, host) =
        HostPackage::install_with_providers(bundled, slice::from_ref(&package), &cancel, configure)
            .unwrap();
    let file =
        |source: &str| SourceFile::new_in_module(URI, source, package.identity.clone()).unwrap();
    let view = |source| fixture_view(source, |m| foundation(m, &[]), &cancel);
    let original = file(SOURCE);
    let root = original.id();
    let previous = view(original).check_program(root, &cancel).unwrap();
    let options = Default::default();
    let (draft, baseline) = {
        let input = CheckedCompilation::from_program_with_provider_evidence(
            &previous,
            &[(&package.identity, &package)],
            &cancel,
        )
        .unwrap();
        let mir = lower_program(&input, &options).unwrap();
        (
            compact_emit::emit(&mir, &cancel).unwrap(),
            input.baseline(&cancel).unwrap(),
        )
    };
    let product = || stripped_product(draft.clone(), &cancel);
    let (only_custom, _) =
        HostPackage::install(slice::from_ref(&package), &cancel, configure).unwrap();
    // Linked bodies from the String module also require its private UTF-8
    // adapters. The missing declaration need not be the fixture's own call site.
    let string = string_provider();
    let Err(LinkError::NativeImport {
        declaration,
        source: NativeLinkFault::Missing,
    }) = only_custom.link(product(), &cancel)
    else {
        panic!("custom-only installation must reject a missing bundled adapter");
    };
    assert!(
        string
            .native_declarations
            .iter()
            .any(|native| native.declaration == declaration)
    );

    let program = engine.link(product(), &cancel).unwrap();
    let update = program
        .bind_scoped::<Player, (i32,), StringRoot>("update", &host)
        .unwrap();
    let mut frozen = program.runtime(RuntimeLimits::default());
    let shared = program.into_shared();
    let mut actor = shared.runtime(RuntimeLimits::default());
    drop(engine);
    let mut player = Player {
        hp: 10,
        label: "aé🙂z".into(),
    };
    let text = actor
        .scope_host_with_cancel(&update, &mut player, (7,), &cancel)
        .unwrap();
    assert_eq!(actor.string(&text).unwrap(), "é🙂");
    assert_eq!(player.hp, 17);

    let base = shared.patch_base().0;
    let directory = base.directory().unwrap();
    let replacement = SOURCE.replace("state.add(delta)", "state.add(delta + 100)");
    let changed = file(&replacement);
    let root = changed.id();
    let (checked, changes) = view(changed)
        .check_update(root, &previous, &cancel)
        .unwrap();
    let input = CheckedCompilation::for_changes(&checked, &baseline, &changes, &cancel).unwrap();
    let mir = lower_changes(&input, &options, directory, &changes).unwrap();
    let patch = compact_emit::emit_patch(&mir, directory, options.optimization.level, &cancel)
        .unwrap()
        .patch;
    let next = patch::prepare(&base, &patch, &cancel).unwrap();
    shared.publish(Update(next)).unwrap();
    let text = actor
        .scope_host_with_cancel(&update, &mut player, (2,), &cancel)
        .unwrap();
    assert_eq!(actor.string(&text).unwrap(), "é🙂");
    assert_eq!(player.hp, 119);
    let text = frozen
        .scope_host_with_cancel(&update, &mut player, (2,), &cancel)
        .unwrap();
    assert_eq!(frozen.string(&text).unwrap(), "é🙂");
    assert_eq!(player.hp, 121);
}

#[test]
fn custom_package_cannot_reclaim_a_bundled_declaration_or_install_a_placement() {
    let cancel = CancellationToken::default();
    let bundled = CompactProviders::core(&cancel).unwrap();
    let declaration = string_provider()
        .native_declarations
        .iter()
        .find(|native| native.declaration.name() == Some("slice"))
        .unwrap();
    let duplicate = ExecutableModule {
        identity: declaration.declaration.module().clone(),
        native_declarations: vec![declaration.clone()],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    assert!(matches!(
        HostPackage::install_with_providers(bundled, &[duplicate], &cancel, |_| {
            panic!("duplicate authority must fail before configuration")
        }),
        Err::<(_, ()), _>(InstallError::Native { declaration: id, source: NativeLinkFault::Duplicate })
            if id == declaration.declaration
    ));

    let bundled = CompactProviders::core(&cancel).unwrap();
    let mut placement = provider();
    placement.native_declarations[0].function.implementation =
        CallableImplementation::Native(declaration.declaration.clone());
    let owner = placement.identity.clone();
    assert!(matches!(
        HostPackage::install_with_providers(bundled, &[placement], &cancel, |_| {
            panic!("a placement cannot authorize a provider")
        }),
        Err::<(_, ()), _>(InstallError::NativeContracts(id)) if id == owner
    ));
}

fn string_provider() -> &'static ExecutableModule {
    let owner = ModuleIdentity::new("kagari-alloc", ["string"]).unwrap();
    kagari_core_image::evidence()
        .unwrap()
        .iter()
        .find(|module| module.identity == owner)
        .unwrap()
}

fn provider() -> ExecutableModule {
    let identity = ModuleIdentity::root(PACKAGE);
    let root = DefinitionId::root(identity.clone()).unwrap();
    let player = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let score = root.child(DefinitionKind::NativeType, "Score", 0).unwrap();
    let score_type = Ty::native_object(NominalTy {
        declaration: score.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let i32_type = Ty::builtin(BuiltinType::I32);
    let getter = root.child(DefinitionKind::Function, "score", 0).unwrap();
    let add = root
        .child(DefinitionKind::Impl, "", 0)
        .unwrap()
        .child(DefinitionKind::Method, "add", 0)
        .unwrap();
    let param = |name: &str, ty| Param {
        name: name.into(),
        ty,
        mutable: false,
    };
    let field = |name: &str, ty, mutable| FieldDef {
        name: name.into(),
        ty,
        mutable,
        visibility: Visibility::Public,
        host_policy: Some(HostFieldPolicy { readable: true }),
    };
    let contract = |id: DefinitionId, kind, fields| TypeDeclaration {
        definition: TypeDef {
            name: id.name().unwrap().into(),
            kind,
            generic_params: vec![],
            bounds: vec![],
            fields,
            variants: vec![],
        },
        declaration: id,
    };
    let mut add = native(
        add,
        vec![
            param("self", score_type.clone()),
            param("delta", i32_type.clone()),
        ],
        i32_type.clone(),
    );
    add.function.method_policy.receiver_access = Some(ReferenceAccess::Mutable);
    let fields = ["hp", "label"].map(|name| {
        HostFieldRef::new(player.child(DefinitionKind::Field, name, 0).unwrap()).unwrap()
    });
    ExecutableModule {
        identity,
        native_declarations: vec![
            native(getter, vec![param("seed", i32_type.clone())], score_type),
            add,
        ],
        native_storage: vec![contract(
            score,
            TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            vec![],
        )],
        host_schemas: vec![contract(
            player,
            TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
            vec![
                field("hp", i32_type, true),
                field("label", Ty::builtin(BuiltinType::String), false),
            ],
        )],
        host_fields: fields.into(),
    }
}

fn native(id: DefinitionId, params: Vec<Param>, result: Ty) -> NativeDeclaration {
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: id.name().unwrap().into(),
                params,
                generic_params: vec![],
                bounds: vec![],
                return_type: result,
            },
            implementation: CallableImplementation::Native(id.clone()),
            host_policy: None,
            method_policy: Default::default(),
        },
        declaration: id,
        callable_requirements: vec![],
        concrete_result: None,
    }
}
