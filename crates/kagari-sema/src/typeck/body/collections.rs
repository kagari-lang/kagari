//! Infer collection operands from one receiver. Header hints never authorize calls.

use crate::{
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, solving::inference_hint},
        table::ResolvedCollection,
        ty::resolve_path_reference,
    },
    types::NominalTyExt,
};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::{
    expr::{CollectionForm, ExprList},
    ids::{ExprId, TypeRefId},
    ty::TypeKind,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_collection(
        &mut self,
        site: ExprId,
        target: TypeRefId,
        form: CollectionForm,
        operands: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let (receiver, omitted) = self.collection_target(site, target, expected);
        if self.stop_requested() {
            return Ty::unknown();
        }
        let shape = match form {
            CollectionForm::Empty => None,
            CollectionForm::Elements | CollectionForm::Repeat => Some(Protocol::FromElements),
            CollectionForm::Entries => Some(Protocol::FromEntries),
        };
        let inputs = shape.and_then(|role| self.collection_protocol(target, &receiver, role));
        // Mask interfaces learned from operands, preserving ones fixed by
        // the impl itself. The actual input types remain the check targets.
        let hints = if receiver.contains_interface() && expected != Some(&receiver) {
            shape.and_then(|role| self.collection_hints(role, &receiver, target, omitted))
        } else {
            None
        };
        let input = |name| {
            let get = |interface| self.collection_input(&receiver, interface, name);
            let required = inputs.as_ref().and_then(get);
            let hint = hints.as_ref().and_then(get).or_else(|| required.clone());
            (required, hint)
        };
        let (first, second) = match form {
            CollectionForm::Entries => (input("Key"), input("Value")),
            CollectionForm::Repeat => {
                let count = Some(Ty::builtin(BuiltinType::U64));
                (input("Element"), (count.clone(), count))
            }
            _ => (input("Element"), (None, None)),
        };

        let mut reachable = true;
        for (index, operand) in operands.iter().enumerate() {
            if self.interrupted() {
                return Ty::unknown();
            }
            let ((context, hint), method, parameter) = match (form, index % 2) {
                (CollectionForm::Entries, 0) => (&first, "put", "key"),
                (CollectionForm::Entries, _) => (&second, "put", "value"),
                (CollectionForm::Repeat, 0) => (&first, "from_repeat", "value"),
                (CollectionForm::Repeat, _) => (&second, "from_repeat", "count"),
                _ => (&first, "append", "item"),
            };
            // A bare variable passed into a diverging expression would default
            // to Never. Only a completed operand can constrain the receiver.
            let hint = hint.as_ref().filter(|ty| {
                !matches!(ty.kind(), TyKind::Infer(_)) && (reachable || !ty.has_infer())
            });
            let actual = self.infer_expr_type_expected(operand, env, hint);
            if !reachable || !self.operand_completes(operand, &actual) {
                reachable = false;
                continue;
            }
            if let Some(ty) = context {
                let actual = self.apply_interface_coercion(operand, actual, hint, env);
                self.check_completed_argument(method, parameter, ty, &(operand, actual), None);
            }
        }

        let receiver = self.semantic_type(&receiver);
        if self.mode.is_solving() || receiver.has_error() {
            return receiver;
        }
        if receiver.has_infer() {
            // List construction precedes every operand. A repeat factory
            // is an ordinary call skipped when argument evaluation exits.
            if !reachable && form != CollectionForm::Repeat {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CannotInferGenericArgument {
                        function_name: "collection literal".into(),
                        parameter: "target type (add an annotation)".into(),
                    })
                    .with_span(self.lowered.module.type_ref_span(target)),
                );
            }
            return receiver;
        }
        let factory = if form == CollectionForm::Repeat {
            Protocol::FromRepeat
        } else {
            Protocol::CollectionLiteral
        };
        if (shape.is_none() || inputs.is_some())
            && let Some(constructor) = self.collection_protocol(target, &receiver, factory)
        {
            self.type_table.insert_collection(
                site,
                ResolvedCollection {
                    receiver: receiver.clone(),
                    constructor,
                    insertion: if form == CollectionForm::Repeat {
                        None
                    } else {
                        inputs
                    },
                },
            );
        }
        receiver
    }

    fn collection_target(
        &mut self,
        site: ExprId,
        target: TypeRefId,
        expected: Option<&Ty>,
    ) -> (Ty, bool) {
        let module = &self.lowered.module;
        if let TypeKind::Named(path) = module.type_ref(target).kind
            && path.single_name() != Some("Self")
        {
            let mut reference = resolve_path_reference(module, path, self.context, false);
            if let TyKind::Struct(base) | TyKind::ValueStruct(base) | TyKind::Enum(base) =
                reference.ty.kind()
                && !base.arguments.is_empty()
            {
                let mut applied = base.clone();
                for (i, arg) in applied.arguments.iter_mut().enumerate() {
                    *arg = self.inference_variable(site, i + 1);
                }
                let ty = match reference.ty.kind() {
                    TyKind::Enum(_) => Ty::enumeration(applied),
                    kind => Ty::script_struct(applied, matches!(kind, TyKind::ValueStruct(_))),
                };
                if let Some(expected) = expected {
                    self.constrain_types(&ty, expected);
                }
                let ty = self.semantic_type(&ty);
                // The inferred receiver is validated as the collection result,
                // after its operands. There is no written application here.
                reference.ty = ty.clone();
                self.type_table.insert_type_ref(target, reference);
                return (ty, true);
            }
        }
        (self.annotation(target), false)
    }

    fn collection_hints(
        &self,
        role: Protocol,
        receiver: &Ty,
        target: TypeRefId,
        omitted: bool,
    ) -> Option<NominalTy> {
        let holes = &self.type_table.inference_holes;
        if !omitted && holes.is_empty() {
            return None;
        }
        let (header, mut substitution) =
            self.aggregates
                .unique_header_match(role, receiver, self.cancel)?;
        if omitted {
            for ty in substitution.values_mut() {
                *ty = inference_hint(ty);
            }
        } else if let TypeKind::Generic { arguments, .. } =
            self.lowered.module.type_ref(target).kind
            && let TyKind::Struct(pattern) | TyKind::ValueStruct(pattern) | TyKind::Enum(pattern) =
                header.for_type.kind()
        {
            // Match holes by position, even when a written argument and an
            // inferred one happen to resolve to the same interface.
            for (arg, pattern) in arguments.positional().zip(&pattern.arguments) {
                if holes.contains_key(&arg)
                    && let TyKind::Parameter(parameter) = pattern.kind()
                    && let Some(ty) = substitution.get_mut(parameter)
                {
                    *ty = inference_hint(ty);
                }
            }
        }
        Some(header.trait_type.substitute(&substitution))
    }

    fn collection_protocol(
        &mut self,
        target: TypeRefId,
        receiver: &Ty,
        role: Protocol,
    ) -> Option<NominalTy> {
        if receiver.has_infer() && self.mode.is_solving() {
            return self
                .aggregates
                .unique_header_for_inference(role, receiver, self.cancel);
        }
        if receiver.is_unresolved() {
            return None;
        }
        let selected = self
            .aggregates
            .language_trait(role)
            .and_then(|trait_ty| self.select_protocol(receiver, trait_ty));
        if selected.is_none() && !self.mode.is_solving() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::GenericBoundNotSatisfied {
                    type_name: self.declarations.display_type(receiver),
                    trait_name: role.name().into(),
                })
                .with_span(self.lowered.module.type_ref_span(target)),
            );
        }
        selected
    }

    fn collection_input(&self, receiver: &Ty, interface: &NominalTy, name: &str) -> Option<Ty> {
        let member = self.declarations.member(
            &interface.declaration,
            DefinitionKind::AssociatedType,
            name,
            0,
        )?;
        let ty = interface
            .associated_types
            .get(member)
            .cloned()
            .unwrap_or_else(|| {
                Ty::new(TyKind::Projection {
                    receiver: Box::new(receiver.clone()),
                    interface: Box::new(interface.clone()),
                    member: member.clone(),
                    arguments: vec![],
                })
            });
        Some(self.semantic_type(&ty))
    }
}
