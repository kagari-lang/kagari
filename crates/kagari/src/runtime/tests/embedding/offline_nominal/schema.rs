//! Independent Host schema and adapters for authored nominal fixtures.
use crate::{
    BytecodeArtifact, CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
    runtime::tests::embedding::providers::{bind_host, declaration},
};
use kagari_common::identity::{
    DefinitionKind, PackageId, map::DefinitionContext, metadata::DefinitionMetadata,
};
use kagari_runtime::{
    host::{HostError, HostObjectId, HostPathAdapter},
    native::{host, installation::source::HostRegistrations},
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceLayer, SourceSnapshot},
};
use kagari_types::{
    declaration::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{HostPathDeclaration, HostPathSegmentDeclaration},
    },
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};
use std::sync::{Arc, Mutex};

pub(super) struct NominalSchema {
    declarations: [ModuleDecl; 3],
    types: Vec<DefinitionMetadata<TypeDeclaration>>,
    count: Option<DefinitionMetadata<HostPathDeclaration>>,
}

impl NominalSchema {
    pub fn new(left: &str, count_access: Option<PathAccess>) -> Self {
        let declarations = [
            declaration("left", &[], left),
            declaration(
                "right",
                &[],
                match count_access {
                    Some(PathAccess::ReadWrite) => include_str!(
                        "../../../../../tests/fixtures/embedding/host/nominal-count-mutable-provider.kgr"
                    ),
                    Some(PathAccess::ReadOnly) => include_str!(
                        "../../../../../tests/fixtures/embedding/host/nominal-count-provider.kgr"
                    ),
                    None => include_str!(
                        "../../../../../tests/fixtures/embedding/host/nominal-related-provider.kgr"
                    ),
                    Some(other) => panic!("invalid count access: {other:?}"),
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
        let context = DefinitionContext::new().unwrap();
        let [item, related, other] = std::array::from_fn(|i| {
            let owner = context.intern_root(declarations[i].identity()).unwrap();
            context
                .intern_child(
                    owner,
                    DefinitionKind::HostType,
                    if i == 2 { "Other" } else { "Item" },
                    0,
                )
                .unwrap()
        });
        let count = count_access.map(|access| {
            let field = context
                .intern_child(item, DefinitionKind::Field, "related", 0)
                .unwrap();
            let count = context
                .intern_child(related, DefinitionKind::Field, "count", 0)
                .unwrap();
            DefinitionMetadata::checked(
                context.snapshot(),
                HostPathDeclaration {
                    root: item,
                    segments: vec![
                        HostPathSegmentDeclaration::Field(field),
                        HostPathSegmentDeclaration::Field(count),
                    ],
                    access,
                    schema_epoch: if access == PathAccess::ReadOnly { 7 } else { 0 },
                },
                &Default::default(),
            )
            .unwrap()
        });
        let field = |name: &str, ty, path_access| FieldDef {
            name: name.into(),
            ty,
            visibility: Visibility::Public,
            mutable: path_access == PathAccess::ReadWrite,
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access,
            }),
        };
        let related_field = field(
            "related",
            Ty::Host(related),
            count_access.unwrap_or(PathAccess::None),
        );
        let count_field = field(
            "count",
            Ty::Builtin(BuiltinType::I32),
            count_access.unwrap_or(PathAccess::None),
        );
        let types = [
            (
                item,
                "Item",
                HostTypeOwnership::HostRoot,
                count_access.unwrap_or(PathAccess::ReadOnly),
                vec![related_field],
            ),
            (
                related,
                "Item",
                HostTypeOwnership::Opaque,
                PathAccess::None,
                count_access.map(|_| count_field).into_iter().collect(),
            ),
            (
                other,
                "Other",
                HostTypeOwnership::Opaque,
                PathAccess::None,
                vec![],
            ),
        ]
        .into_iter()
        .map(|(declaration, name, ownership, path_access, fields)| {
            DefinitionMetadata::checked(
                context.snapshot(),
                TypeDeclaration {
                    declaration,
                    definition: TypeDef {
                        name: name.into(),
                        fields,
                        kind: TypeDefKind::Host(HostTypePolicy {
                            ownership,
                            reflection: HostReflectionPolicy::Hidden,
                            path_access,
                        }),
                        generic_params: vec![],
                        bounds: vec![],
                        variants: vec![],
                    },
                },
                &Default::default(),
            )
            .unwrap()
        })
        .collect();
        Self {
            declarations,
            types,
            count,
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
        adapter: Option<HostPathAdapter>,
    ) -> CompileResult<KagariEngine> {
        let mut builder = KagariEngine::builder().unwrap();
        builder.install_source_providers(
            &self.declarations,
            self.packages(),
            vec![bindings],
            HostRegistrations {
                types: self.types.clone(),
                paths: adapter
                    .map(|adapter| (self.count_path().clone(), adapter))
                    .into_iter()
                    .collect(),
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

    pub fn artifact(
        &self,
        engine: &KagariEngine,
        filename: &str,
        text: &str,
    ) -> DefinitionMetadata<BytecodeArtifact> {
        let file = engine
            .set_source(filename, text.into(), SourceLayer::Base)
            .unwrap();
        let checked = engine
            .compile_snapshot(self.source(engine, file), file, &Default::default())
            .unwrap();
        engine.emit_artifact(&checked, Default::default()).unwrap()
    }

    pub fn count_path(&self) -> &DefinitionMetadata<HostPathDeclaration> {
        self.count.as_ref().unwrap()
    }

    /// Expected transitive schemas omit the installed, unrelated Other type.
    pub fn required_types(&self, context: &DefinitionContext) -> Vec<TypeDeclaration> {
        self.types[..2]
            .iter()
            .map(|ty| {
                ty.import_into(context, &Default::default())
                    .unwrap()
                    .into_records()
            })
            .collect()
    }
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
