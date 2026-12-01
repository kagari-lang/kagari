//! Documented Native declarations and owned host arguments/results.
use kagari::{
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
};
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_runtime::native::{binding::NativeResult, typed::NativeContext};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use std::{slice, sync::Arc};

fn main() {
    let application = PackageId("application".into());
    let text = ModuleDecl::from_source(
        ModuleIdentity {
            package: application.clone(),
            path: vec!["text".into()],
        },
        include_str!("typed_native/text.kgr"),
    )
    .unwrap();
    let mut bindings = NativeBindings::new(&text);
    bindings
        .bind(
            NativeTarget::Function { name: "split_once" },
            |_cx: &mut NativeContext<'_>,
             (text, separator): (String, String)|
             -> NativeResult<Option<(String, String)>> {
                Ok(text
                    .split_once(&separator)
                    .map(|(head, tail)| (head.to_owned(), tail.to_owned())))
            },
        )
        .unwrap();

    let cancel = Default::default();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_source_providers(
            slice::from_ref(&text),
            PackageEnvironment::new([(application.clone(), PackageScope::default())].into())
                .unwrap(),
            vec![bindings],
            Default::default(),
            &cancel,
        )
        .unwrap();
    let engine = builder.build().unwrap();

    let client = PackageId("typed-native-client".into());
    let script = Arc::new(
        SourceFile::new_in_module(
            "memory://typed.kgr",
            include_str!("typed_native/script.kgr"),
            ModuleIdentity {
                package: client.clone(),
                path: vec![],
            },
        )
        .unwrap(),
    );
    let file = script.id();
    let packages = PackageEnvironment::new(
        [
            (application.clone(), PackageScope::default()),
            (
                client.clone(),
                PackageScope {
                    dependency_aliases: [("application".into(), application)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let source = SourceSnapshot::single_file(script)
        .project_modules(
            |file| Some(file.module_identity().clone()),
            packages,
            &cancel,
        )
        .unwrap();
    let source = engine.prepare_snapshot(source, [&client], &cancel).unwrap();
    let checked = engine.compile_snapshot(source, file, &cancel).unwrap();
    let program = engine.prepare(&checked, Default::default()).unwrap();

    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    let fields: Option<(String, String)> = runtime
        .execute_typed(&loaded, "split_text", ("hello,雪,".to_owned(),), &context)
        .unwrap();
    assert_eq!(fields, Some(("hello".to_owned(), "雪,".to_owned())));
    println!("{fields:?}");
}
