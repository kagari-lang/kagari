use super::{
    BindingError, CapturedModuleDecl, NativeBindings, NativeCallableContract, NativeTarget,
    check_bindings,
};
use crate::declaration_export::ModuleDecl;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext,
        metadata::DefinitionMetadata,
    },
};
use kagari_hir::analysis::AnalysisDatabase;
use kagari_runtime::native::{
    assembly::authoring::PendingBinding, binding::NativeResult, catalog::DeclarationCatalog,
    typed::NativeContext,
};
use kagari_source::{
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::requirement::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::{cell::Cell, rc::Rc, slice, sync::Arc};

const TARGETS: &str = include_str!("../../../tests/fixtures/source_bindings/targets.kgr");
const OVERRIDE: NativeTarget<'_> = NativeTarget::ImplMethod {
    header: "impl/* comment */<T> Read for Packet<T> where T : Marker",
    method: "read",
};

fn owner() -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId("bindings".into()),
        path: vec!["api".into()],
    }
}

fn declaration(text: &str) -> ModuleDecl {
    ModuleDecl::from_source(owner(), text).unwrap()
}

fn capture(declaration: &ModuleDecl) -> SourceSnapshot {
    let file = SourceFile::new_in_module(
        "memory://bindings/api.kgr",
        declaration.text(),
        declaration.identity().clone(),
    )
    .unwrap();
    SourceSnapshot::single_file(Arc::new(file))
}

fn adapter(_: &mut NativeContext<'_>, (): ()) -> NativeResult<i32> {
    Ok(1)
}

#[test]
fn checked_signatures_keep_default_override_and_inherent_targets_distinct() {
    let declaration = declaration(TARGETS);
    let source = capture(&declaration);
    let mut pending = NativeBindings::new(&declaration);
    for target in [
        NativeTarget::Function { name: "number" },
        NativeTarget::TraitDefault {
            trait_name: "Read",
            method: "read",
        },
        OVERRIDE,
        NativeTarget::ImplMethod {
            header: "impl Packet<i32>",
            method: "read",
        },
    ] {
        pending.bind(target, adapter).unwrap();
    }
    assert!(matches!(
        pending.bind(
            NativeTarget::ImplMethod {
                header: "impl<T> Read for Packet<T> where T: Marker",
                method: "read"
            },
            adapter,
        ),
        Err(BindingError::DuplicateTarget { .. })
    ));

    let (providers, checked) = check_bindings(
        &mut AnalysisDatabase::default(),
        source.clone(),
        vec![pending],
        &Default::default(),
    )
    .unwrap();
    assert_eq!(providers.revision(), source.revision());
    assert_eq!(checked.len(), 4);

    let records = checked
        .iter()
        .map(|binding| &binding.declaration)
        .collect::<Vec<_>>();
    let signature = |index: usize| records[index].records();
    let i32_ty = Ty::Builtin(BuiltinType::I32);
    assert_eq!(signature(0).params[0].ty, i32_ty);
    for record in &records {
        assert_eq!(record.records().return_type, i32_ty);
    }
    let ids = records
        .iter()
        .map(|entry| match entry.records().implementation {
            CallableImplementation::Native(id) => id,
            ref other => panic!("expected direct Native target, got {other:?}"),
        })
        .collect::<Vec<_>>();
    let definitions = records[0].definitions();
    let trait_id = definitions.parent(ids[1]).unwrap().unwrap();
    assert_eq!(
        definitions.resolve(trait_id).unwrap().last().unwrap().name,
        "Read"
    );
    assert_eq!(signature(1).params[0].ty, Ty::SelfType(trait_id));

    let override_impl = definitions.parent(ids[2]).unwrap().unwrap();
    let inherent_impl = definitions.parent(ids[3]).unwrap().unwrap();
    assert_ne!(override_impl, inherent_impl);
    assert_eq!(signature(2).generic_params.len(), 1);
    assert_eq!(signature(2).generic_params[0].owner, override_impl);
    let Ty::Struct(receiver) = &signature(2).params[0].ty else {
        panic!("expected Packet<T>")
    };
    let parameter = Ty::Parameter {
        owner: override_impl,
        position: 0,
    };
    assert_eq!(receiver.arguments.as_slice(), slice::from_ref(&parameter));
    assert_eq!(signature(2).bounds[0].ty, parameter);
    let constraint = signature(2).bounds[0].constraints[0].declaration;
    assert_eq!(
        definitions
            .resolve(constraint)
            .unwrap()
            .last()
            .unwrap()
            .name,
        "Marker"
    );

    let Ty::Struct(receiver) = &signature(3).params[0].ty else {
        panic!("expected Packet<i32>")
    };
    assert_eq!(receiver.arguments, [i32_ty]);
    assert!(signature(3).generic_params.is_empty());
}

#[test]
fn missing_member_and_non_native_body_are_not_binding_targets() {
    let declaration = declaration(TARGETS);
    let source = capture(&declaration);
    let mut analysis = AnalysisDatabase::default();
    for (target, not_native) in [
        (
            NativeTarget::TraitDefault {
                trait_name: "Other",
                method: "required",
            },
            true,
        ),
        (
            NativeTarget::TraitDefault {
                trait_name: "Other",
                method: "scripted",
            },
            true,
        ),
        (
            NativeTarget::ImplMethod {
                header: "impl Read for Fallback",
                method: "read",
            },
            false,
        ),
        (
            NativeTarget::ImplMethod {
                header: "impl<T> Read for Packet<T>",
                method: "read",
            },
            false,
        ),
    ] {
        let mut pending = NativeBindings::new(&declaration);
        pending.bind(target, adapter).unwrap();
        let result = check_bindings(
            &mut analysis,
            source.clone(),
            vec![pending],
            &Default::default(),
        );
        if not_native {
            assert!(
                matches!(result, Err(BindingError::NotNative { .. })),
                "{target:?}"
            );
        } else {
            assert!(
                matches!(result, Err(BindingError::MissingTarget { .. })),
                "{target:?}"
            );
        }
    }
}

#[test]
fn repeated_impl_header_is_ambiguous_even_when_only_one_has_the_method() {
    let declaration =
        declaration("struct P {} impl P { native fn one(self); } impl P { native fn two(self); }");
    let mut bindings = NativeBindings::new(&declaration);
    bindings
        .bind(
            NativeTarget::ImplMethod {
                header: "impl P",
                method: "one",
            },
            adapter,
        )
        .unwrap();
    let result = check_bindings(
        &mut AnalysisDatabase::default(),
        capture(&declaration),
        vec![bindings],
        &Default::default(),
    );
    assert!(
        matches!(result, Err(BindingError::AmbiguousTarget { .. })),
        "{:?}",
        result.err()
    );
}

#[test]
fn checked_capture_rejects_same_file_after_text_changes_and_reverts() {
    let declaration = declaration("native fn number() -> i32;");
    let mut db = SourceDatabase::default();
    let capture = |db: &mut SourceDatabase, text: &str| {
        db.replace_captured(
            vec![CapturedSource {
                key: "memory://bindings/api.kgr".into(),
                display_name: "memory://bindings/api.kgr".into(),
                module: owner(),
                text: text.into(),
            }],
            Default::default(),
            &Default::default(),
        )
        .unwrap()
    };
    let original = capture(&mut db, declaration.text());
    let captured = CapturedModuleDecl::new(&declaration, &original).unwrap();
    let changed = capture(&mut db, "native fn number() -> i64;");
    assert!(matches!(
        CapturedModuleDecl::new(&declaration, &changed),
        Err(BindingError::CaptureMismatch(_))
    ));
    let reverted = capture(&mut db, declaration.text());
    assert_eq!(
        original.module(&owner()).unwrap().id(),
        reverted.module(&owner()).unwrap().id()
    );
    let mut analysis = AnalysisDatabase::default();
    let before = analysis.signatures(original, &Default::default()).unwrap();
    assert!(captured.checked_file(&before).is_ok());
    let after = analysis.signatures(reverted, &Default::default()).unwrap();
    assert!(matches!(
        captured.checked_file(&after),
        Err(BindingError::CaptureMismatch(_))
    ));
}

#[test]
fn configuration_runs_only_for_checked_unique_targets_and_keeps_requirement_slots() {
    let declaration = declaration(TARGETS);
    let source = capture(&declaration);
    let target = NativeTarget::TraitDefault {
        trait_name: "Read",
        method: "read",
    };
    let mut analysis = AnalysisDatabase::default();
    let stages = Rc::new(Cell::new(0));
    let bind = || {
        let configured = stages.clone();
        let prepared = stages.clone();
        let mut bindings = NativeBindings::new(&declaration);
        bindings
            .bind_contract(
                target,
                move |signature, _| {
                    configured.set(configured.get() + 1);
                    let definitions = signature.definitions();
                    let Ty::SelfType(owner) = signature.records().params[0].ty else {
                        panic!("expected trait receiver")
                    };
                    let operation = NativeCallableRequirement {
                        receiver: Ty::SelfType(owner),
                        interface: NominalTy {
                            declaration: owner,
                            arguments: vec![],
                            associated_types: Default::default(),
                        },
                        member: definitions
                            .lookup_child(owner, DefinitionKind::Method, "read", 0)
                            .unwrap(),
                        arguments: vec![],
                    };
                    Ok(DefinitionMetadata::checked(
                        definitions.clone(),
                        NativeCallableContract {
                            callable_requirements: vec![operation.clone(), operation],
                            ..Default::default()
                        },
                        &Default::default(),
                    )
                    .unwrap())
                },
                PendingBinding::implementation_with(move |_| {
                    prepared.set(prepared.get() + 10);
                    Ok(adapter)
                }),
            )
            .unwrap();
        bindings
    };
    assert!(matches!(
        check_bindings(
            &mut analysis,
            source.clone(),
            vec![bind(), bind()],
            &Default::default()
        ),
        Err(BindingError::DuplicateTarget { .. })
    ));
    assert_eq!(stages.get(), 0);

    let (_, mut checked) =
        check_bindings(&mut analysis, source, vec![bind()], &Default::default()).unwrap();
    let checked = checked.pop().unwrap();
    let original_scope = checked.declaration.definitions().id();
    let context = DefinitionContext::new().unwrap();
    let configured = checked
        .configure(
            &context,
            &DeclarationCatalog::default(),
            &CancellationToken::default(),
        )
        .unwrap();
    assert_eq!(stages.get(), 1);

    assert_ne!(configured.declaration.definitions().id(), original_scope);
    let record = configured.declaration.records();
    assert_eq!(record.callable_requirements.len(), 2);
    assert_eq!(
        record.callable_requirements[0],
        record.callable_requirements[1]
    );
    assert_eq!(record.callable_requirements[0].member, record.declaration);
    assert_eq!(
        record.callable_requirements[0].receiver,
        record.function.params[0].ty
    );
    drop(configured.preparation);
}
