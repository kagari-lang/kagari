//! Independent Host schemas and bindings for authored nominal fixtures.
use crate::{
    BytecodeArtifact, CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::CheckedModule,
        source_bindings::{NativeBindings, NativeTarget},
    },
    runtime::tests::embedding::providers::{bind_host, declaration},
};
use kagari_base::identity::{DefinitionKind, PackageId, definition::DefinitionId};
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::{
    host::{HostError, HostObjectId, fields::HostFieldBinding},
    native::{host, installation::source::HostRegistrations},
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceLayer, SourceSnapshot},
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::sync::{Arc, Mutex};

pub(super) struct NominalSchema {
    declarations: [ModuleDecl; 3],
    types: Vec<TypeDeclaration>,
}

impl NominalSchema {
    pub fn new(left: &str, with_count: bool) -> Self {
        let declarations = [
            declaration("left", &[], left),
            declaration(
                "right",
                &[],
                if with_count {
                    include_str!(
                        "../../../../../tests/fixtures/embedding/host/nominal-count-mutable-provider.kgr"
                    )
                } else {
                    include_str!(
                        "../../../../../tests/fixtures/embedding/host/nominal-related-provider.kgr"
                    )
                },
            ),
            declaration(
                "unused",
                &[],
                include_str!(
                    "../../../../../tests/fixtures/embedding/host/nominal-unused-provider.kgr"
                ),
            ),
        ];
        let [item, related, other] = std::array::from_fn(|i| {
            let owner = DefinitionId::root(declarations[i].identity().clone()).unwrap();
            owner
                .child(
                    DefinitionKind::HostType,
                    if i == 2 { "Other" } else { "Item" },
                    0,
                )
                .unwrap()
        });
        let field = |name: &str, ty, mutable| FieldDef {
            name: name.into(),
            ty,
            visibility: Visibility::Public,
            mutable,
            host_policy: Some(HostFieldPolicy { readable: true }),
        };
        let related_field = field("related", Ty::host(related.clone()), false);
        let count_fields = with_count
            .then(|| field("count", Ty::builtin(BuiltinType::I32), true))
            .into_iter()
            .collect();
        let ownership = if with_count {
            HostTypeOwnership::HostRoot
        } else {
            HostTypeOwnership::Opaque
        };
        let types = [
            (
                item,
                "Item",
                HostTypeOwnership::HostRoot,
                vec![related_field],
            ),
            (related, "Item", ownership, count_fields),
            (other, "Other", HostTypeOwnership::Opaque, vec![]),
        ]
        .into_iter()
        .map(|(declaration, name, ownership, fields)| TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: name.into(),
                fields,
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership,
                    reflection: HostReflectionPolicy::Hidden,
                }),
                generic_params: vec![],
                bounds: vec![],
                variants: vec![],
            },
        })
        .collect();
        Self {
            declarations,
            types,
        }
    }

    pub fn bindings(&self) -> NativeBindings<'_> {
        NativeBindings::new(&self.declarations[0])
    }

    fn packages(&self) -> PackageEnvironment {
        PackageEnvironment::new(
            [
                (
                    PackageId::new("left"),
                    PackageScope {
                        dependency_aliases: [("right".into(), PackageId::new("right"))].into(),
                        ..Default::default()
                    },
                ),
                (PackageId::new("right"), PackageScope::default()),
                (PackageId::new("unused"), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap()
    }

    pub fn engine(
        &self,
        bindings: NativeBindings<'_>,
        fields: Vec<(HostFieldRef, HostFieldBinding)>,
    ) -> CompileResult<KagariEngine> {
        let mut builder = KagariEngine::builder().unwrap();
        builder.install_source_providers(
            &self.declarations,
            self.packages(),
            vec![bindings],
            HostRegistrations {
                types: self.types.clone(),
                fields,
            },
            &Default::default(),
        )?;
        builder.build()
    }

    pub fn source(&self, engine: &KagariEngine, file: FileId) -> SourceSnapshot {
        let source = engine.source_snapshot();
        let caller = source
            .file(file)
            .unwrap()
            .module_identity()
            .package()
            .clone();
        let packages = self.packages();
        let mut scopes = packages.scopes().clone();
        scopes.insert(
            caller,
            PackageScope {
                dependency_aliases: [("left".into(), PackageId::new("left"))].into(),
                ..Default::default()
            },
        );
        source.with_packages(PackageEnvironment::new(scopes).unwrap())
    }

    pub fn artifact(&self, engine: &KagariEngine, filename: &str, text: &str) -> BytecodeArtifact {
        let checked = self.check(engine, filename, text);
        engine.emit_artifact(&checked, Default::default()).unwrap()
    }

    pub fn check(&self, engine: &KagariEngine, filename: &str, text: &str) -> CheckedModule {
        let file = engine
            .set_source(filename, text.into(), SourceLayer::Base)
            .unwrap();
        engine
            .compile_snapshot(self.source(engine, file), file, &Default::default())
            .unwrap()
    }

    pub fn related_field(&self) -> HostFieldRef {
        host_field(&self.types[0], "related")
    }

    pub fn count_field(&self) -> HostFieldRef {
        host_field(&self.types[1], "count")
    }

    /// Expected transitive schemas omit the installed, unrelated Other type.
    pub fn required_types(&self) -> Vec<TypeDeclaration> {
        self.types[..2].to_vec()
    }
}

fn host_field(schema: &TypeDeclaration, name: &str) -> HostFieldRef {
    HostFieldRef::new(
        schema
            .declaration
            .child(DefinitionKind::Field, name, 0)
            .unwrap(),
    )
    .unwrap()
}

pub(super) fn bind_make(
    bindings: &mut NativeBindings<'_>,
    trace: Arc<Mutex<Vec<&'static str>>>,
    label: &'static str,
) {
    let policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    bind_host(
        bindings,
        NativeTarget::Function { name: "make" },
        policy.clone(),
        host::callback(policy, move |cx, _| {
            trace.lock().unwrap().push(label);
            let root = cx.runtime().host().root(HostObjectId(7)).unwrap();
            let root = cx.runtime_mut().host_root_value(root).unwrap();
            cx.import(&root)
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
}
