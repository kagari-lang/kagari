//! The actual fixture producer and canonical-byte assertion compile the same capture.
use crate::{native_enums, provider, try_carrier};
use kagari::{
    BytecodeArtifact,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
};
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding,
    binding::{NativeBinding, NativeResult},
    catalog::DeclarationCatalog,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_stdlib::namespaces;

const ENTRY: &str = "memory://feature-artifact.kgr";

pub fn emit(script: &str) -> BytecodeArtifact {
    let cancel = Default::default();
    let external = PackageId::new("external");
    let declarations = [
        (
            "fixture",
            include_str!("../fixtures/feature_providers/fixture.kgr"),
        ),
        (
            "enums",
            include_str!("../fixtures/feature_providers/enums.kgr"),
        ),
        (
            "try_carrier",
            include_str!("../fixtures/feature_providers/try_carrier.kgr"),
        ),
    ]
    .map(|(name, text)| {
        ModuleDecl::from_source(ModuleIdentity::new(external.clone(), [name]).unwrap(), text)
            .unwrap()
    });
    let bindings = vec![
        handler(&declarations[0]),
        enums(&declarations[1]),
        carrier(&declarations[2]),
    ];
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_and_providers(
            None,
            &declarations,
            PackageEnvironment::new([(external.clone(), Default::default())].into()).unwrap(),
            bindings,
            Default::default(),
            &cancel,
        )
        .unwrap();
    let engine = builder.build().unwrap();

    let root = ModuleIdentity::root("feature-artifact");
    let packages = PackageEnvironment::new(
        [
            (
                root.package().clone(),
                PackageScope {
                    dependency_aliases: [("external".into(), external.clone())].into(),
                    ..Default::default()
                },
            ),
            (external, Default::default()),
        ]
        .into(),
    )
    .unwrap();
    let mut files = vec![CapturedSource {
        key: ENTRY.into(),
        display_name: ENTRY.into(),
        module: root.clone(),
        text: script.into(),
    }];
    files.extend(declarations.iter().map(|declaration| CapturedSource {
        key: format!("memory://{}/declaration.kgr", declaration.identity()),
        display_name: format!("{}.kgr", declaration.identity()),
        module: declaration.identity().clone(),
        text: declaration.text().into(),
    }));
    let sources = SourceDatabase::default()
        .replace_captured(files, packages, &cancel)
        .unwrap();
    let file = sources.module(&root).unwrap().id();
    let sources = engine
        .prepare_snapshot(sources, [root.package()], &cancel)
        .unwrap();
    let checked = engine.compile_snapshot(sources, file, &cancel).unwrap();
    engine.emit_artifact(&checked, Default::default()).unwrap()
}

fn handler(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    bindings
        .bind_storage("Handler", provider::handler_storage())
        .unwrap();
    bindings
        .bind(NativeTarget::Function { name: "from_fn" }, provider::fill)
        .unwrap();
    bindings
        .bind(
            NativeTarget::Function { name: "hold" },
            provider::hold_binding(Default::default()),
        )
        .unwrap();
    bindings
        .bind(
            NativeTarget::ImplMethod {
                header: "impl<T> Handler<T>",
                method: "apply",
            },
            provider::apply,
        )
        .unwrap();
    bindings
}

fn enums(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    for &name in native_enums::CONSTRUCTORS {
        let owner = declaration.identity().clone();
        bind_with(
            &mut bindings,
            NativeTarget::Function { name },
            move |catalog| {
                let event = catalog.checked_named_type(&owner, "Event")?;
                let other = catalog.checked_named_type(&owner, "Other")?;
                Ok(native_enums::construct(
                    name,
                    event.variant("Data")?,
                    event.variant("Closed")?,
                    other.variant("Data")?,
                ))
            },
        );
    }
    for &name in native_enums::READERS {
        let owner = declaration.identity().clone();
        bind_with(
            &mut bindings,
            NativeTarget::Function { name },
            move |catalog| {
                let event = catalog.checked_named_type(&owner, "Event")?;
                Ok(native_enums::read(
                    name,
                    event.variant("Data")?,
                    event.variant("Closed")?,
                ))
            },
        );
    }
    bindings
}

fn carrier(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    for (header, method) in [
        (
            "impl<T> FromResidual<Option<!>> for Carrier<T>",
            "from_residual",
        ),
        ("impl<T> Try for Carrier<T>", "from_output"),
        ("impl<T> Try for Carrier<T>", "branch"),
    ] {
        let owner = declaration.identity().clone();
        bind_with(
            &mut bindings,
            NativeTarget::ImplMethod { header, method },
            move |catalog| {
                let carrier = catalog.checked_named_type(&owner, "Carrier")?;
                let none = || {
                    catalog
                        .checked_named_type(&namespaces::type_owner("Option"), "Option")?
                        .variant("None")
                };
                Ok(match method {
                    "from_residual" => {
                        try_carrier::from_residual(carrier.variant("Stop")?, none()?)
                    }
                    "from_output" => try_carrier::from_output(carrier.variant("Data")?),
                    _ => {
                        let flow = catalog.checked_named_type(
                            &namespaces::type_owner("ControlFlow"),
                            "ControlFlow",
                        )?;
                        try_carrier::branch(
                            carrier.variant("Data")?,
                            carrier.variant("Stop")?,
                            none()?,
                            flow.variant("Continue")?,
                            flow.variant("Break")?,
                        )
                    }
                })
            },
        );
    }
    bindings
}

fn bind_with(
    bindings: &mut NativeBindings<'_>,
    target: NativeTarget<'_>,
    factory: impl FnOnce(&DeclarationCatalog) -> NativeResult<NativeBinding> + 'static,
) {
    bindings
        .bind_contract(
            target,
            |_, _| Ok(Default::default()),
            PendingBinding::implementation_with(move |preparation| factory(preparation.catalog())),
        )
        .unwrap();
}
