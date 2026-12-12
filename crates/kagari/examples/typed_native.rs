//! Documented Native declarations with checked String arguments and an owned pair.
use kagari::{
    HostPackage,
    engine::source::{SourceSession, export},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{
    CompactProviders, Dto, DtoRoot, ManagedOutput, NativeCtx, NativeFault, NativeFn, NativeRef,
    Parameter, StringRoot, typed,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::declaration::{FnSignatureCore, Param};
use std::{slice, sync::Arc};

type Pair = (String, String);

struct SplitOnce;

impl NativeFn for SplitOnce {
    type Args = (&'static str, &'static str);
    type Output = Option<ManagedOutput<Dto<Pair>>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (text, separator): (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<Self::Output, NativeFault> {
        let pair = cx.string(&text)?.split_once(cx.string(&separator)?);
        let owned = pair.map(|(head, tail)| (head.to_owned(), tail.to_owned()));
        owned.map(|pair| cx.encode_dto(pair)).transpose()
    }
}

fn main() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::new("application", ["text"]).unwrap();
    let client = ModuleIdentity::root("typed-native-client");
    let binding = binding_id(&owner, "split_once").unwrap();
    let contract = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![NativeDeclaration {
            declaration: binding.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "split_once".into(),
                    params: ["text", "separator"]
                        .into_iter()
                        .map(|name| Param {
                            name: name.into(),
                            ty: StringRoot::ty(),
                            mutable: false,
                        })
                        .collect(),
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: DtoRoot::<Option<Pair>>::ty(),
                },
                implementation: CallableImplementation::Native(binding.clone()),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("application".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |uri: &str, identity, text: &str| {
        let file = SourceFile::new_in_module(uri, text, identity).unwrap();
        SourceSnapshot::single_file(Arc::new(file)).with_packages(packages.clone())
    };
    let documents = capture(
        "memory://application/text.kgr",
        owner,
        include_str!("typed_native/text.kgr"),
    );
    let script = capture(
        "memory://typed.kgr",
        client.clone(),
        include_str!("typed_native/script.kgr"),
    );
    let entry = script.module(&client).unwrap().id();
    let session = SourceSession::core(None, &cancel)
        .unwrap()
        .with_providers(documents, vec![contract.clone()], &cancel)
        .unwrap();
    let checked = session.compile_snapshot(script, entry, &cancel).unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop(checked);
    drop(session);

    let providers = CompactProviders::core(&cancel).unwrap();
    let (engine, ()) = HostPackage::install_with_providers(
        providers,
        slice::from_ref(&contract),
        &cancel,
        |package| package.bind_native(&binding, typed::<SplitOnce>()),
    )
    .unwrap();
    let (verified, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = engine.link(verified, &cancel).unwrap();
    let split = program
        .bind::<(StringRoot,), DtoRoot<Option<Pair>>>("split_text")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    for (input, expected) in [
        ("hello,雪,", Some(("hello".into(), "雪,".into()))),
        ("no separator", None),
    ] {
        let input = actor.root_string(input, &cancel).unwrap();
        let root = actor.call(split, (&input,), &cancel).unwrap();
        let fields = actor
            .decode_dto(&root, Default::default(), &cancel)
            .unwrap();
        assert_eq!(fields, expected);
        println!("{fields:?}");
    }
}
