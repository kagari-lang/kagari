//! Infer callee generic substitutions by structurally matching semantic types.
//! This is separate from body-local solver variables; the caller validates the
//! applied signature and repeated occurrences after collecting substitutions.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSearchLimits},
    },
    typeck::{GenericBounds, members},
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_types::ty::{NominalTy, Ty, TyKind};

/// Available implementation evidence at the inference site. Header matching
/// passes None: finding a substitution does not authorize receiver conversion.
#[derive(Clone, Copy)]
pub(crate) struct Context<'a> {
    pub aggregates: &'a CatalogView<'a>,
    pub assumptions: &'a GenericBounds,
}

/// Infer only the callee's parameters. Repeated occurrences are checked against
/// the resulting signature by the caller; no source spelling participates.
pub(crate) fn infer(
    expected: &Ty,
    actual: &Ty,
    parameters: &[NamedGenericParam],
    substitution: &mut TypeSubstitution,
    cancel: &CancellationToken,
    context: Option<Context<'_>>,
) -> Result<(), ImplementationSearchError> {
    if let (Some(context), TyKind::Trait(expected_interface)) = (context, expected.kind())
        && !matches!((actual).kind(), TyKind::Trait(actual) if expected_interface.declaration == actual.declaration)
    {
        return context.infer_argument(
            expected_interface,
            actual,
            parameters,
            substitution,
            cancel,
        );
    }
    if let (Some(context), TyKind::Trait(target)) = (context, actual.kind())
        && matches!(
            (expected).kind(),
            TyKind::Struct(_)
                | TyKind::ValueStruct(_)
                | TyKind::NativeObject(_)
                | TyKind::Enum(_)
                | TyKind::Array(_)
        )
    {
        return context.infer_result(expected, target, parameters, substitution, cancel);
    }
    let mut pending = vec![(expected, actual)];
    while let Some((expected, actual)) = pending.pop() {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if matches!((actual).kind(), TyKind::Unknown | TyKind::Error) {
            continue;
        }
        match (expected.kind(), actual.kind()) {
            (TyKind::NativeObject(expected), TyKind::NativeObject(actual))
            | (TyKind::Struct(expected), TyKind::Struct(actual))
            | (TyKind::ValueStruct(expected), TyKind::ValueStruct(actual))
            | (TyKind::Enum(expected), TyKind::Enum(actual))
            | (TyKind::Trait(expected), TyKind::Trait(actual))
                if expected.declaration == actual.declaration
                    && expected.arguments.len() == actual.arguments.len() =>
            {
                pending.extend(expected.arguments.iter().zip(&actual.arguments).rev());
                for (member, expected) in &expected.associated_types {
                    if let Some(actual) = actual.associated_types.get(member) {
                        pending.push((expected, actual));
                    }
                }
            }
            (TyKind::Parameter(parameter), _)
                if parameters.iter().any(|p| &p.identity == parameter) =>
            {
                substitution
                    .entry(parameter.clone())
                    .and_modify(|inferred| inferred.recover_from(actual))
                    .or_insert_with(|| actual.clone());
            }
            (TyKind::Tuple(expected), TyKind::Tuple(actual)) if expected.len() == actual.len() => {
                pending.extend(expected.iter().zip(actual).rev());
            }

            (TyKind::Range(expected, a), TyKind::Range(actual, b)) if a == b => {
                pending.push((expected, actual));
            }
            (TyKind::Array(expected), TyKind::Array(actual)) => {
                pending.push((expected, actual));
            }

            (
                TyKind::Function {
                    params: ep,
                    result: er,
                },
                TyKind::Function {
                    params: ap,
                    result: ar,
                },
            ) if ep.len() == ap.len() => {
                pending.push((er, ar));
                pending.extend(ep.iter().zip(ap).rev());
            }
            _ => {}
        }
    }
    Ok(())
}

impl Context<'_> {
    fn infer_argument(
        self,
        expected_interface: &NominalTy,
        actual: &Ty,
        parameters: &[NamedGenericParam],
        substitution: &mut TypeSubstitution,
        cancel: &CancellationToken,
    ) -> Result<(), ImplementationSearchError> {
        let mut selected = None;
        for available in members::interfaces(
            self.aggregates,
            actual,
            Some(&expected_interface.declaration),
            self.assumptions,
            None,
            cancel,
        )? {
            cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            let mut candidate = substitution.clone();
            infer(
                &Ty::interface(expected_interface.clone()),
                &Ty::interface(available.clone()),
                parameters,
                &mut candidate,
                cancel,
                None,
            )?;
            let applied = expected_interface.substitute(&candidate);
            if applied.arguments != available.arguments
                || !applied
                    .associated_types
                    .iter()
                    .all(|(id, ty)| available.associated_types.get(id) == Some(ty))
            {
                continue;
            }
            if selected
                .as_ref()
                .is_some_and(|previous| previous != &candidate)
            {
                // Preserve the unresolved input for the caller's inference diagnostic.
                return Ok(());
            }
            selected = Some(candidate);
        }
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if let Some(selected) = selected {
            *substitution = selected;
        }
        Ok(())
    }

    fn infer_result(
        self,
        expected: &Ty,
        target: &NominalTy,
        parameters: &[NamedGenericParam],
        substitution: &mut TypeSubstitution,
        cancel: &CancellationToken,
    ) -> Result<(), ImplementationSearchError> {
        let mut selected = None;
        observe::count("sema.inference_scans", 1);
        for candidate in self
            .aggregates
            .declared_trait_implementations(&target.declaration, cancel)
        {
            let implementation = candidate.map_err(|_| ImplementationSearchError::Cancelled)?;
            observe::count("sema.inference_rows", 1);
            let mut receiver_arguments = TypeSubstitution::default();
            infer(
                &implementation.for_type,
                expected,
                &implementation.generic_params,
                &mut receiver_arguments,
                cancel,
                None,
            )?;
            let header = implementation.trait_type.substitute(&receiver_arguments);
            let mut candidate = substitution.clone();
            infer(
                &Ty::interface(header),
                &Ty::interface(target.clone()),
                parameters,
                &mut candidate,
                cancel,
                None,
            )?;
            // Contextual return inference can start with unknown receiver arguments.
            // Discharge the implementation bounds only after solving those slots.
            let receiver = expected.substitute(&candidate);
            if self
                .aggregates
                .concrete_interface_implementation(
                    target,
                    &receiver,
                    self.assumptions,
                    ImplementationSearchLimits {
                        max_checks: 100_000,
                        max_depth: 64,
                    },
                    cancel,
                )?
                .is_none()
            {
                continue;
            }
            if selected
                .as_ref()
                .is_some_and(|previous| previous != &candidate)
            {
                return Ok(());
            }
            selected = Some(candidate);
        }
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if let Some(selected) = selected {
            *substitution = selected;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::SemanticDb,
        tests::{analyze_with_standard, with_standard_sources},
    };
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_source::{
        diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
    };
    use kagari_types::{scalar::BuiltinType, ty::GenericParam};
    use std::sync::Arc;

    fn definition(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
        let root = DefinitionId::root(ModuleIdentity::single_file(module)).unwrap();
        root.child(kind, name, 0).unwrap()
    }

    fn foundation_interface(catalog: &CatalogView<'_>, name: &str) -> NominalTy {
        NominalTy {
            declaration: catalog
                .traits()
                .find(|item| item.id.name() == Some(name))
                .unwrap()
                .id
                .clone(),
            arguments: vec![],
            associated_types: Default::default(),
        }
    }

    #[test]
    fn collection_context_infers_slots_across_native_and_declared_views() {
        let source = Arc::new(SourceFile::new("memory://views.kgr", "fn consume<T>() {}"));
        let id = source.id();
        let snapshot = SemanticDb::default()
            .snapshot(
                with_standard_sources(SourceSnapshot::single_file(source)),
                &Default::default(),
            )
            .unwrap();
        let facts = snapshot
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .clone();
        let definitions = &facts.facts().declarations;
        let parameter = NamedGenericParam {
            identity: GenericParam {
                owner: definitions
                    .member(
                        definitions
                            .source_root(facts.facts().lowered.source.module_identity())
                            .unwrap(),
                        DefinitionKind::Function,
                        "consume",
                        0,
                    )
                    .unwrap()
                    .into(),
                position: 0,
            },
            name: "T".into(),
        };
        let cancel = CancellationToken::default();
        let catalog = facts.facts().aggregates.scope(&cancel).unwrap();
        let mut expected = foundation_interface(&catalog, "Set");
        expected.arguments = vec![parameter.as_type()];
        let integer = Ty::builtin(BuiltinType::I32);
        let mut writable = foundation_interface(&catalog, "MutableSet");
        writable.arguments = vec![integer.clone()];
        {
            let actual = Ty::interface(writable);

            let mut substitution = TypeSubstitution::default();
            infer(
                &Ty::interface(expected.clone()),
                &actual,
                std::slice::from_ref(&parameter),
                &mut substitution,
                &cancel,
                Some(Context {
                    aggregates: &catalog,
                    assumptions: &Default::default(),
                }),
            )
            .unwrap();
            assert_eq!(substitution[&parameter], integer);
        }
    }

    #[test]
    fn interface_argument_inference_checks_bounds_and_rejects_ambiguous_applications() {
        let declarations = r#"
trait Read<T> { fn read(self) -> T; }
struct Cell<T> { val value: T }
impl<T: Eq> Read<T> for Cell<T> { fn read(self) -> T { self.value } }
struct Both {}
impl Read<i32> for Both { fn read(self) -> i32 { 42 } }
impl Read<i64> for Both { fn read(self) -> i64 { 42i64 } }
fn take<T>(value: Read<T>) -> T { value.read() }
fn identity<T>(value: T) -> T { value }
fn make<T: Eq>() -> Cell<T> { loop {} }
"#;
        for (body, accepted) in [
            (
                "fn main() -> i32 { val x = Cell { value: 42 }; take(x) }",
                true,
            ),
            (
                "fn forward<T: Eq>(value: T) -> T { val x = Cell { value }; take(x) }",
                true,
            ),
            (
                "fn main() { val x = Cell { value: 1.0f32 }; take(x); }",
                false,
            ),
            (
                "fn main() -> i32 { val x = Both {}; val value: i32 = take(x); value }",
                true,
            ),
            ("fn main() { val x = Both {}; take(x); }", false),
            ("fn inferred_result() -> Read<i32> { make() }", true),
            ("fn invalid_result() -> Read<f32> { make() }", false),
            (
                "fn pass(value: Read<i32>) -> Read<i32> { identity(value) }",
                true,
            ),
        ] {
            let source =
                SourceFile::new("interface-inference.kgr", format!("{declarations}\n{body}"));
            let analysis = analyze_with_standard(&source).unwrap();
            if accepted {
                assert!(
                    analysis.diagnostics().is_empty(),
                    "{body}: {:?}",
                    analysis.diagnostics()
                );
            } else {
                assert!(
                    analysis.diagnostics().iter().any(|diagnostic| matches!(
                        diagnostic.kind,
                        DiagnosticKind::CannotInferGenericArgument { .. }
                    )),
                    "{body}: {:?}",
                    analysis.diagnostics()
                );
            }
        }
    }

    #[test]
    fn deep_inference_is_iterative_cancellable_and_preserves_member_order() {
        let parameter = NamedGenericParam {
            identity: GenericParam {
                owner: definition("deep.kgr", DefinitionKind::Function, "infer").into(),
                position: 0,
            },
            name: "T".into(),
        };
        let mut expected = parameter.as_type();
        let mut actual = Ty::builtin(BuiltinType::I32);
        for _ in 0..10_000 {
            expected = Ty::array(Box::new(expected));
            actual = Ty::array(Box::new(actual));
        }
        let mut substitution = TypeSubstitution::default();
        let cancelled = kagari_base::cancellation::CancellationToken::default();
        cancelled.cancel();
        infer(
            &expected,
            &actual,
            std::slice::from_ref(&parameter),
            &mut substitution,
            &cancelled,
            None,
        )
        .unwrap_err();
        assert!(substitution.is_empty());
        infer(
            &expected,
            &actual,
            std::slice::from_ref(&parameter),
            &mut substitution,
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(substitution[&parameter], Ty::builtin(BuiltinType::I32));
        // Drop the synthetic deep inputs iteratively too; this test isolates traversal.
        for mut ty in [expected, actual] {
            while let TyKind::Array(element) = ty.into_kind() {
                ty = *element;
            }
        }
        substitution.clear();
        infer(
            &Ty::tuple(vec![parameter.as_type(); 2]),
            &Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::builtin(BuiltinType::Bool),
            ]),
            std::slice::from_ref(&parameter),
            &mut substitution,
            &Default::default(),
            None,
        )
        .unwrap();
        assert_eq!(substitution[&parameter], Ty::builtin(BuiltinType::I32));
    }

    #[test]
    fn deep_recovery_and_conflicts_use_iterative_member_walks() {
        let mut recovering: Ty = Ty::error();
        let mut integer = Ty::builtin(BuiltinType::I32);
        let mut boolean = Ty::builtin(BuiltinType::Bool);
        for _ in 0..10_000 {
            recovering = Ty::array(Box::new(recovering));
            integer = Ty::array(Box::new(integer));
            boolean = Ty::array(Box::new(boolean));
        }
        assert!(!recovering.conflicts_with(&integer));
        recovering.recover_from(&integer);
        assert!(!recovering.conflicts_with(&integer));
        assert!(recovering.conflicts_with(&boolean));
        recovering.recover_from(&boolean);
        assert!(!recovering.conflicts_with(&integer));
        for mut ty in [recovering, integer, boolean] {
            while let TyKind::Array(element) = ty.into_kind() {
                ty = *element;
            }
        }
    }

    #[test]
    fn recovery_keeps_independent_facts_without_crossing_shape_boundaries() {
        let mut value: Ty = Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            Ty::tuple(vec![Ty::error(), Ty::builtin(BuiltinType::Bool)]),
        ]);
        let other = Ty::tuple(vec![
            Ty::builtin(BuiltinType::Bool),
            Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::builtin(BuiltinType::I32),
            ]),
        ]);
        value.recover_from(&other);
        assert_eq!(
            value,
            Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::tuple(vec![
                    Ty::builtin(BuiltinType::I32),
                    Ty::builtin(BuiltinType::Bool)
                ])
            ])
        );
        assert!(value.conflicts_with(&other));
        let mut different_arity: Ty = Ty::tuple(vec![Ty::error()]);
        different_arity.recover_from(&Ty::tuple(vec![Ty::builtin(BuiltinType::I32); 2]));
        assert_eq!(different_arity, Ty::tuple(vec![Ty::error()]));

        let declaration = definition("a.kgr", DefinitionKind::Struct, "Box");
        let mut nominal = Ty::structure(NominalTy {
            associated_types: Default::default(),
            declaration: declaration.clone(),
            arguments: vec![Ty::error()],
        });
        let before = nominal.clone();
        nominal.recover_from(&Ty::enumeration(NominalTy {
            associated_types: Default::default(),
            declaration,
            arguments: vec![Ty::builtin(BuiltinType::I32)],
        }));
        assert_eq!(nominal, before);
        let foreign = definition("b.kgr", DefinitionKind::Struct, "Box");
        nominal.recover_from(&Ty::structure(NominalTy {
            associated_types: Default::default(),
            declaration: foreign,
            arguments: vec![Ty::builtin(BuiltinType::I32)],
        }));
        assert_eq!(nominal, before);
    }

    #[test]
    fn nominal_inference_requires_matching_declaration_kind_and_arity() {
        let declaration = definition("generic.kgr", DefinitionKind::Struct, "Box");
        let parameter = NamedGenericParam {
            identity: GenericParam {
                owner: (&declaration).into(),
                position: 0,
            },
            name: "T".into(),
        };
        for make in [
            Ty::native_object,
            Ty::structure,
            Ty::enumeration,
            Ty::interface,
        ] {
            let template = make(NominalTy {
                associated_types: Default::default(),
                declaration: declaration.clone(),
                arguments: vec![Ty::array(Box::new(parameter.as_type()))],
            });
            let actual = make(NominalTy {
                associated_types: Default::default(),
                declaration: declaration.clone(),
                arguments: vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))],
            });
            let mut substitution = TypeSubstitution::default();
            infer(
                &template,
                &actual,
                std::slice::from_ref(&parameter),
                &mut substitution,
                &Default::default(),
                None,
            )
            .unwrap();
            assert_eq!(template.substitute(&substitution), actual);
            assert_eq!(substitution.len(), 1);
            let foreign = definition("other.kgr", DefinitionKind::Struct, "Box");
            let wrong_kind = match actual.kind() {
                TyKind::Struct(ty) => Ty::enumeration(ty.clone()),
                TyKind::NativeObject(ty) | TyKind::Enum(ty) | TyKind::Trait(ty) => {
                    Ty::structure(ty.clone())
                }
                _ => unreachable!(),
            };
            for mismatch in [
                make(NominalTy {
                    associated_types: Default::default(),
                    declaration: foreign,
                    arguments: vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))],
                }),
                make(NominalTy {
                    associated_types: Default::default(),
                    declaration: declaration.clone(),
                    arguments: Vec::new(),
                }),
                wrong_kind,
            ] {
                substitution.clear();
                infer(
                    &template,
                    &mismatch,
                    std::slice::from_ref(&parameter),
                    &mut substitution,
                    &Default::default(),
                    None,
                )
                .unwrap();
                assert!(substitution.is_empty());
            }
        }
    }
}
