use super::{BindingError, CapturedModuleDecl, NativeSelectors, NativeTarget, check_bindings};
use crate::declaration_export::ModuleDecl;
use kagari_base::identity::ModuleIdentity;
use kagari_sema::db::SemanticDb;
use kagari_source::{
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, Ty, TyKind},
};
use std::{slice, sync::Arc};

const TARGETS: &str = include_str!("../../../tests/fixtures/source_bindings/targets.kgr");
const OVERRIDE: NativeTarget<'_> = NativeTarget::ImplMethod {
    header: "impl/* comment */<T> Read for Packet<T> where T : Marker",
    method: "read",
};

fn owner() -> ModuleIdentity {
    ModuleIdentity::new("bindings", ["api"]).unwrap()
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

#[test]
fn checked_signatures_keep_default_override_and_inherent_targets_distinct() {
    let declaration = declaration(TARGETS);
    let source = capture(&declaration);
    let mut pending = NativeSelectors::new(&declaration);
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
        pending.push(target).unwrap();
    }
    assert!(matches!(
        pending.push(NativeTarget::ImplMethod {
            header: "impl<T> Read for Packet<T> where T: Marker",
            method: "read"
        },),
        Err(BindingError::DuplicateTarget { .. })
    ));

    let (providers, checked) = check_bindings(
        &mut SemanticDb::default(),
        source.clone(),
        vec![pending],
        &Default::default(),
    )
    .unwrap();
    assert_eq!(providers.revision(), source.revision());
    assert_eq!(checked.len(), 4);

    let signature = |index: usize| &checked[index].signature;
    let i32_ty = Ty::builtin(BuiltinType::I32);
    assert_eq!(signature(0).params[0].ty, i32_ty);
    for binding in &checked {
        assert_eq!(binding.signature.return_type, i32_ty);
    }
    let trait_id = checked[1].id.parent().unwrap();
    assert_eq!(trait_id.name().unwrap(), "Read");
    assert_eq!(signature(1).params[0].ty, Ty::self_type(trait_id.clone()));

    let override_impl = checked[2].id.parent().unwrap();
    let inherent_impl = checked[3].id.parent().unwrap();
    assert_ne!(override_impl, inherent_impl);
    assert_eq!(signature(2).generic_params.len(), 1);
    assert_eq!(
        signature(2).generic_params[0].owner.authored(),
        Some(override_impl)
    );
    let TyKind::Struct(receiver) = signature(2).params[0].ty.kind() else {
        panic!("expected Packet<T>")
    };
    let parameter = Ty::parameter(GenericParam {
        owner: override_impl.into(),
        position: 0,
    });
    assert_eq!(receiver.arguments.as_slice(), slice::from_ref(&parameter));
    assert_eq!(signature(2).bounds[0].ty, parameter);
    let constraint = &signature(2).bounds[0].constraints[0].declaration;
    assert_eq!(constraint.name().unwrap(), "Marker");

    let TyKind::Struct(receiver) = signature(3).params[0].ty.kind() else {
        panic!("expected Packet<i32>")
    };
    assert_eq!(receiver.arguments, [i32_ty]);
    assert!(signature(3).generic_params.is_empty());
}

#[test]
fn missing_member_and_non_native_body_are_not_binding_targets() {
    let declaration = declaration(TARGETS);
    let source = capture(&declaration);
    let mut analysis = SemanticDb::default();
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
        let mut pending = NativeSelectors::new(&declaration);
        pending.push(target).unwrap();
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
    let mut bindings = NativeSelectors::new(&declaration);
    bindings
        .push(NativeTarget::ImplMethod {
            header: "impl P",
            method: "one",
        })
        .unwrap();
    let result = check_bindings(
        &mut SemanticDb::default(),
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
    let mut analysis = SemanticDb::default();
    let before = analysis.snapshot(original, &Default::default()).unwrap();
    assert!(captured.checked_file(&before).is_ok());
    let after = analysis.snapshot(reverted, &Default::default()).unwrap();
    assert!(matches!(
        captured.checked_file(&after),
        Err(BindingError::CaptureMismatch(_))
    ));
}

#[test]
fn checked_selectors_cannot_repeat_an_authored_target_across_groups() {
    let declaration = declaration(TARGETS);
    let source = capture(&declaration);
    let selectors = || {
        let mut bindings = NativeSelectors::new(&declaration);
        bindings
            .push(NativeTarget::TraitDefault {
                trait_name: "Read",
                method: "read",
            })
            .unwrap();
        bindings
    };
    assert!(matches!(
        check_bindings(
            &mut SemanticDb::default(),
            source,
            vec![selectors(), selectors()],
            &Default::default(),
        ),
        Err(BindingError::DuplicateTarget { .. })
    ));
}
