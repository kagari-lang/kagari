use super::{HostRegistrations, NativeInstallation, SourceRegistrations};
use crate::{
    Runtime,
    error::RuntimeErrorKind,
    host::{HostObjectId, HostPathAdapter, HostSchemaEpoch},
    interpreter_tests::common::round_trip_bytecode,
    native::{
        adapter::{Explicit, NativeAdapter},
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding, NativeResult},
        catalog::{DeclarationCatalog, source::CheckedSourceModule},
        declarations::SelectedCall,
        typed::NativeContext,
    },
    test_support::{
        bytecode::load_bytecode,
        native::{invoke::invoke, program::ProgramFixture},
    },
    value::view::ValueView,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    module::BytecodeModule,
    program::{ModuleRef, verified::VerifiedBytecodeProgram},
};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_to_mir},
};
use kagari_exec::declarations::{
    FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    host::{
        HostCallPolicy, HostFieldPolicy, HostPassingStyle, HostReflectionPolicy, HostTypeOwnership,
        HostTypePolicy, PathAccess,
    },
    path::{
        HostPathDeclaration, HostPathSegmentDeclaration, NativePathOperation,
        NativePathOperationKind,
    },
};
use kagari_sema::{
    analysis::{AnalysisDatabase, signatures::FileSignatures},
    compile_input::native::checked_native_signature,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    callable::CallableKind,
    declaration::{
        FnDecl as FnHeader, FnSignatureCore, ImplDecl, Param, TraitDef, TypeDef as TypeHeader,
        TypeKind,
    },
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::{cell::Cell, rc::Rc};

const SOURCE: &str = include_str!("../../../../tests/fixtures/native/checked-source-provider.kgr");
fn i32_ty() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

#[test]
fn checked_source_rejects_builtin_owners_even_with_verified_origins() {
    let cancel = CancellationToken::default();
    let reject = |catalog| {
        let error = NativeInstallation::prepare_checked_source(
            &[],
            catalog,
            [],
            SourceRegistrations::default(),
            &cancel,
        )
        .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(
            error
                .to_string()
                .contains("checked source batch claims a built-in package owner"),
            "{error}"
        );
    };
    reject(
        DeclarationCatalog::default()
            .with_builtin_core(&cancel)
            .unwrap(),
    );
    for package in ["kagari-core", "kagari-alloc"] {
        let owner = ModuleIdentity::new(package, ["foreign"]).unwrap();
        let program = ProgramFixture {
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                identity: owner.clone(),
                ..Default::default()
            }],
            exports: Default::default(),
        }
        .build();
        let verified = VerifiedBytecodeProgram::new(program, &cancel).unwrap();
        let catalog = DeclarationCatalog::default()
            .with_verified_modules(&verified, [&owner])
            .unwrap();
        assert!(catalog.authored_origin(&owner).is_some());
        reject(catalog);
    }
}

type Binding = (NativeDeclaration, PendingBinding);

struct Provider<'a> {
    file: &'a FileSignatures,
    read: DefinitionId,
    baseline: DefinitionId,
    default: DefinitionId,
    overridden: DefinitionId,
    inherent: DefinitionId,
    produce: DefinitionId,
    read_hp: DefinitionId,
    player: DefinitionId,
    hp: DefinitionId,
    override_type: DefinitionId,
    impls: [DefinitionId; 3],
}

impl<'a> Provider<'a> {
    fn new(file: &'a FileSignatures) -> Self {
        let root = DefinitionId::root(file.source().module_identity().clone())
            .ok()
            .unwrap();
        let child = |parent: &DefinitionId, kind, name, occurrence| {
            parent.child(kind, name, occurrence).ok().unwrap()
        };
        let read = child(&root, DefinitionKind::Trait, "Read", 0);
        let impls = [0, 1, 2].map(|index| child(&root, DefinitionKind::Impl, "", index));
        let player = child(&root, DefinitionKind::HostType, "Player", 0);
        Self {
            file,
            read: read.clone(),
            impls: impls.clone(),
            player: player.clone(),
            baseline: child(&read, DefinitionKind::Method, "baseline", 0),
            default: child(&read, DefinitionKind::Method, "sample", 0),
            overridden: child(&impls[1], DefinitionKind::Method, "sample", 0),
            inherent: child(&impls[2], DefinitionKind::Method, "raw", 0),
            produce: child(&root, DefinitionKind::Function, "produce", 0),
            read_hp: child(&root, DefinitionKind::Function, "read_hp", 0),
            hp: child(&player, DefinitionKind::Field, "hp", 0),
            override_type: child(&root, DefinitionKind::Struct, "Override", 0),
        }
    }

    fn identity(&self) -> &ModuleIdentity {
        self.file.source().module_identity()
    }

    fn signature(&self, id: DefinitionId) -> FnHeader {
        checked_native_signature(self.file, &id, &Default::default()).unwrap()
    }

    fn schema(&self) -> TypeDef {
        TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
                path_access: PathAccess::ReadOnly,
            }),
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields: vec![FieldDef {
                name: "hp".into(),
                ty: i32_ty(),
                visibility: Visibility::Public,
                mutable: false,
                host_policy: Some(HostFieldPolicy {
                    readable: true,
                    path_access: PathAccess::ReadOnly,
                }),
            }],
        }
    }

    fn path(&self) -> HostPathDeclaration {
        HostPathDeclaration {
            root: self.player.clone(),
            segments: vec![HostPathSegmentDeclaration::Field(self.hp.clone())],
            access: PathAccess::ReadOnly,
            schema_epoch: 27,
        }
    }

    fn requirement(&self, receiver: Ty, member: DefinitionId) -> NativeCallableRequirement {
        NativeCallableRequirement {
            receiver,
            interface: nominal(self.read.clone()),
            member,
            arguments: vec![],
        }
    }

    fn catalog(&self) -> DeclarationCatalog {
        let baseline = |ty, kind| FnHeader {
            kind,
            signature: FnSignatureCore {
                name: "baseline".into(),
                params: vec![Param {
                    name: "self".into(),
                    ty,
                    mutable: false,
                }],
                generic_params: vec![],
                bounds: vec![],
                return_type: i32_ty(),
            },
        };
        let trait_def = TraitDef {
            name: "Read".into(),
            methods: vec![
                baseline(Ty::self_type(self.read.clone()), CallableKind::Required),
                self.signature(self.default.clone()),
            ],
            associated_consts: vec![],
            associated_types: vec![],
            supertraits: vec![],
            bounds: vec![],
            generic_params: vec![],
            conversion_adapter: None,
        };
        let override_type = Ty::structure(nominal(self.override_type.clone()));
        let impl_decl = |for_type, trait_type, methods| ImplDecl {
            for_type,
            trait_type,
            methods,
            generic_params: vec![],
            bounds: vec![],
        };
        let implementations = vec![
            (
                self.impls[0].clone(),
                impl_decl(
                    i32_ty(),
                    Some(nominal(self.read.clone())),
                    vec![baseline(i32_ty(), CallableKind::Script)],
                ),
            ),
            (
                self.impls[1].clone(),
                impl_decl(
                    override_type.clone(),
                    Some(nominal(self.read.clone())),
                    vec![
                        baseline(override_type.clone(), CallableKind::Script),
                        self.signature(self.overridden.clone()),
                    ],
                ),
            ),
            (
                self.impls[2].clone(),
                impl_decl(
                    override_type,
                    None,
                    vec![self.signature(self.inherent.clone())],
                ),
            ),
        ];
        let host = self.schema().semantic();
        DeclarationCatalog::from_checked_source(
            [CheckedSourceModule {
                identity: self.identity().clone(),

                traits: vec![trait_def],
                implementations,
                types: vec![
                    host,
                    TypeHeader {
                        name: "Override".into(),
                        kind: TypeKind::Struct,
                        generic_params: vec![],
                        bounds: vec![],
                        fields: vec![],
                        variants: vec![],
                    },
                ],
                native_signatures: [
                    self.default.clone(),
                    self.overridden.clone(),
                    self.inherent.clone(),
                    self.produce.clone(),
                    self.read_hp.clone(),
                ]
                .map(|id| (id.clone(), self.signature(id)))
                .into(),
            }],
            &Default::default(),
        )
        .unwrap()
    }

    fn host(&self) -> HostRegistrations {
        HostRegistrations {
            types: vec![TypeDeclaration {
                declaration: self.player.clone(),
                definition: self.schema(),
            }],
            paths: vec![(
                self.path(),
                HostPathAdapter::new().with_read(|_, _| Ok(ValueView::from(17))),
            )],
        }
    }

    fn bindings(&self, count: &Rc<Cell<usize>>) -> Vec<Binding> {
        let declaration = |id: DefinitionId| NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: self.signature(id.clone()).signature,
                implementation: CallableImplementation::Native(id),
                host_policy: None,
                method_policy: Default::default(),
            },
            path_operation: None,
            concrete_result: None,
            callable_requirements: vec![],
        };
        let mut default = declaration(self.default.clone());
        default.callable_requirements = vec![self.requirement(i32_ty(), self.baseline.clone())];
        let default_count = count.clone();
        let default_binding = PendingBinding::implementation_with(move |prep| {
            default_count.set(default_count.get() + 1);
            let declaration = prep.declaration();
            let template = declaration;
            assert_eq!(template.function.signature.params[0].name, "__receiver");
            assert_eq!(template.function.signature.generic_params.len(), 1);
            let selected = SelectedCall::at_slot(declaration, 0)?;
            Ok(AuthoredDefault(NativeBinding::declared(
                declaration,
                move |cx: &mut NativeContext<'_>, (value,): (i32,)| {
                    Ok(cx
                        .selected_method::<(i32,), i32>(&selected)?
                        .call(cx, (value,))?
                        + 10)
                },
            )))
        });
        let mut produce = declaration(self.produce.clone());
        let receiver = produce.function.signature.generic_params[0].as_type();
        produce.concrete_result = Some(receiver.clone());
        produce.callable_requirements = [
            self.baseline.clone(),
            self.default.clone(),
            self.baseline.clone(),
        ]
        .map(|member| self.requirement(receiver.clone(), member))
        .into();
        let produce_count = count.clone();
        let produce_binding = PendingBinding::implementation_with(move |prep| {
            produce_count.set(produce_count.get() + 1);
            let declaration = prep.declaration();
            let slots = [
                SelectedCall::at_slot(declaration, 0)?,
                SelectedCall::at_slot(declaration, 1)?,
                SelectedCall::at_slot(declaration, 2)?,
            ];
            Ok(NativeBinding::declared(
                declaration,
                move |cx: &mut NativeContext<'_>, (value,): (i32,)| {
                    let results = [0, 1, 2].map(|slot| {
                        cx.selected_method::<(i32,), i32>(&slots[slot])
                            .and_then(|method| method.call(cx, (value,)))
                            .unwrap()
                    });
                    assert_eq!(results, [value, value + 10, value]);
                    Ok(value)
                },
            ))
        });
        let mut read_hp = declaration(self.read_hp.clone());
        read_hp.function.host_policy = Some(HostCallPolicy {
            passing: vec![HostPassingStyle::Owned],
            effects: Default::default(),
        });
        read_hp.path_operation = Some(NativePathOperation {
            path: self.path(),
            kind: NativePathOperationKind::Read,
        });
        let constant = |value| {
            PendingBinding::implementation(NativeBinding::new(
                [Codec::Value],
                Codec::Value,
                move |_| Ok(ValueView::from(value)),
            ))
        };
        [
            (default, default_binding),
            (declaration(self.overridden.clone()), constant(20_i32)),
            (declaration(self.inherent.clone()), constant(30_i32)),
            (produce, produce_binding),
            (read_hp, PendingBinding::path_operation()),
        ]
        .into_iter()
        .collect()
    }
}

fn nominal(declaration: DefinitionId) -> NominalTy {
    NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    }
}

struct AuthoredDefault(NativeBinding);

impl NativeAdapter<Explicit, ()> for AuthoredDefault {
    fn prepare(self, signature: &FnDecl, _: &DeclarationCatalog) -> NativeResult<NativeBinding> {
        assert_eq!(signature.signature.name, "sample");
        assert_eq!(signature.signature.params[0].name, "self");
        assert!(matches!(
            (signature.signature.params[0].ty).kind(),
            TyKind::SelfType(_)
        ));
        Ok(self.0)
    }
}

#[test]
fn checked_source_provider_seals_once_and_executes_through_source_free_loading() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("provider.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let mut analysis = AnalysisDatabase::default();
    let signatures = analysis.signatures(sources.snapshot(), &cancel).unwrap();
    let snapshot = analysis.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let source = &checked
        .modules()
        .iter()
        .find(|module| module.lowered.source.module_identity().path_eq(&["api"]))
        .unwrap()
        .lowered
        .source;
    let provider = Provider::new(signatures.file(source.id()).unwrap());
    let catalog = provider.catalog();
    let player = catalog
        .checked_named_type(provider.identity(), "Player")
        .unwrap();
    assert_eq!(
        player.apply([]).unwrap().abi(),
        &Ty::host(provider.player.clone())
    );
    assert!(catalog.type_reference(&provider.player).is_err());
    let prepares = Rc::new(Cell::new(0));
    let rejected = |bindings, host, reason: &str| {
        let error = NativeInstallation::prepare_checked_source(
            &[],
            provider.catalog(),
            bindings,
            SourceRegistrations {
                host,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(prepares.get(), 0);
    };
    let mut wrong_schema = provider.host();
    let mut schema = wrong_schema.types.pop().unwrap();
    schema.definition.fields[0].mutable = true;
    wrong_schema.types.push(schema);
    rejected(
        provider.bindings(&prepares),
        wrong_schema,
        "Host schema differs",
    );

    let mut missing_field_policy = provider.host();
    missing_field_policy.types[0].definition.fields[0].host_policy = None;
    rejected(
        provider.bindings(&prepares),
        missing_field_policy,
        "Host schema differs",
    );

    let mut bindings = provider.bindings(&prepares);
    let (declaration, pending) = bindings.pop().unwrap();
    let mut declaration = declaration;
    declaration.function.host_policy = None;
    bindings.push((declaration, pending));
    rejected(
        bindings,
        provider.host(),
        "invalid authored Native contract",
    );

    let mut bindings = provider.bindings(&prepares);
    bindings[4].0.function.implementation =
        CallableImplementation::Native(provider.produce.clone());
    rejected(
        bindings,
        provider.host(),
        "differs from its checked signature",
    );

    let mut bindings = provider.bindings(&prepares);
    let (declaration, pending) = bindings.swap_remove(3);
    let mut declaration = declaration;
    declaration.concrete_result = Some(Ty::builtin(BuiltinType::Bool));
    bindings.push((declaration, pending));
    rejected(
        bindings,
        provider.host(),
        "native concrete result does not implement",
    );

    let installation = NativeInstallation::prepare_checked_source(
        &[],
        provider.catalog(),
        provider.bindings(&prepares),
        SourceRegistrations {
            host: provider.host(),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(prepares.get(), 2);
    let [evidence] = installation.executable_modules().as_ref() else {
        panic!("single provider owner")
    };
    assert_eq!(evidence.native_declarations.len(), 5);
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(provider.identity(), evidence)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_to_mir(&admitted, &Default::default()).unwrap();
    let bytecode = round_trip_bytecode(
        lower_program_to_bytecode(&mir, &Default::default())
            .unwrap()
            .into_unverified(),
    );
    let error = load_bytecode(&mut Runtime::default(), "missing", bytecode.clone()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    for _ in 0..2 {
        let mut runtime = installation.runtime(Default::default());
        let loaded = load_bytecode(&mut runtime, "checked-provider", bytecode.clone()).unwrap();
        let result = runtime
            .execute(&loaded, "main", &[], &Default::default())
            .unwrap();
        assert_eq!(result.return_value.as_i32(), Some(460));
        let ty = runtime
            .types()
            .get_by_name(&format!("{}::Player", provider.identity()))
            .unwrap()
            .id;
        let root = runtime
            .register_host_root(HostObjectId(1), ty, HostSchemaEpoch::new(27))
            .unwrap();
        let root = runtime.host_root_value(root).unwrap();
        let selected = runtime.select_program(&loaded).unwrap();
        let (owner, import) = selected
            .members()
            .find_map(|module| {
                module
                    .bytecode
                    .native_imports
                    .iter()
                    .position(|entry| entry.binding.name() == Some("read_hp"))
                    .map(|index| (module, index))
            })
            .unwrap();
        assert_eq!(
            invoke(&mut runtime, &owner, import, &[root])
                .unwrap()
                .as_i32(),
            Some(17)
        );
    }
    assert_eq!(prepares.get(), 2);
}
