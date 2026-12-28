//! Local checked static-expression facts, without transitive dependency protection.

use super::{BodyBuilder, FactKind, definition};
use kagari_base::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
    span::Span,
};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_sema::{
    CheckedAnalysis,
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::table::{
        CallTarget, ResolvedCall, ResolvedInterfaceImplementation, ResolvedTypeTarget,
    },
};
use kagari_types::ty::{GenericParam, Ty};
use std::iter::once;

impl BodyBuilder {
    fn reference(
        &mut self,
        module: &CheckedAnalysis,
        span: Span,
        name: ResolvedName,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let target = module.declarations.target(name.clone()).or_else(|| {
            if let ResolvedName::Definition(id) = &name {
                module
                    .imported_functions
                    .get(&name)
                    .map(|function| &function.site)
                    .or_else(|| {
                        module
                            .aggregates
                            .inherent_method_by_id(id)
                            .map(|method| &method.site)
                    })
                    .or_else(|| module.imported_constants.get(id).map(|item| &item.site))
                    .or_else(|| module.imported_statics.get(id).map(|item| &item.site))
                    .or_else(|| {
                        module
                            .declarations
                            .imported_types()
                            .resolved(&name)
                            .map(|item| &item.declaration)
                    })
            } else {
                None
            }
        });
        if let Some(target) = target {
            match target.id {
                DeclarationId::Definition(ref id) => {
                    return self.fact(span, FactKind::Reference, vec![id.clone()], vec![], cancel);
                }
                DeclarationId::GenericParameter {
                    ref owner,
                    position,
                } => {
                    return self.fact(
                        span,
                        FactKind::Type,
                        vec![],
                        vec![
                            GenericParam {
                                owner: owner.into(),
                                position,
                            }
                            .as_type(),
                        ],
                        cancel,
                    );
                }
                DeclarationId::Binding(_) => {}
            }
        }
        let (binding, ty) = match name {
            ResolvedName::Local(id) => (
                module.lowered.module.local_span(id),
                module.typed.type_table().local_type(id),
            ),
            ResolvedName::Param(id) => (
                module.lowered.module.parameter_site(id).name_or_full(),
                module
                    .typed
                    .signatures()
                    .parameter(id)
                    .map(|param| param.ty.clone()),
            ),

            ResolvedName::Namespace(_) | ResolvedName::Module(_) => return Ok(()),
            _ => return Err(DefinitionReferenceError::InvalidContract),
        };
        self.fact(
            span,
            FactKind::Binding,
            vec![],
            ty.as_ref().cloned().into_iter().collect(),
            cancel,
        )?;
        let related = self.site(binding);
        self.body
            .facts
            .last_mut()
            .expect("inserted binding")
            .related
            .push(related);
        Ok(())
    }

    fn call(
        &mut self,
        module: &CheckedAnalysis,
        span: Span,
        call: &ResolvedCall,
        value: bool,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let mut types: Vec<_> = call.type_arguments.to_vec();
        let (kind, targets) = match &call.target {
            CallTarget::SourceFunction(id) => (
                if value {
                    FactKind::FunctionValue
                } else {
                    FactKind::Call
                },
                vec![id.clone()],
            ),
            CallTarget::Function(id) => (
                if value {
                    FactKind::FunctionValue
                } else {
                    FactKind::Call
                },
                vec![definition(module, ResolvedName::Function(*id))?],
            ),
            CallTarget::TraitMethod { method, interface } => {
                let receiver = call
                    .receiver
                    .and_then(|id| module.typed.type_table().expr_type(id));
                types.insert(0, Ty::interface((interface).clone()));
                if let Some(receiver) = receiver {
                    types.insert(0, receiver.clone());
                }

                (FactKind::TraitCall, vec![method.clone()])
            }
            CallTarget::Value => (FactKind::Call, vec![]),
            CallTarget::TerminatingCallee => return Ok(()),
        };
        self.fact(span, kind, targets, types, cancel)?;
        if let Some(signature) = &call.signature {
            self.fact(
                span,
                FactKind::Signature,
                vec![],
                signature
                    .params
                    .iter()
                    .cloned()
                    .chain([signature.return_type.clone()])
                    .collect(),
                cancel,
            )?;
        }
        Ok(())
    }

    fn expression(
        &mut self,
        module: &CheckedAnalysis,
        id: ExprId,
        kind: &ExprKind,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let table = module.typed.type_table();
        let span = module.lowered.module.expr_span(id);
        if let Some(ty) = table.expr_type(id) {
            self.fact(span, FactKind::Type, vec![], vec![ty.clone()], cancel)?;
        }
        if let Some(name) = module.names.expr_resolution(id) {
            self.reference(module, span, name, cancel)?;
        }
        if let Some(call) = table.call_resolution(id) {
            self.call(
                module,
                span,
                &call,
                matches!(kind, ExprKind::Name { .. }),
                cancel,
            )?;
        }
        if let Some(receiver) = table.protocol_receiver(id) {
            self.fact(
                span,
                FactKind::Protocol,
                vec![],
                vec![receiver.clone()],
                cancel,
            )?;
        }
        if let Some(constant) = table.associated_const(id) {
            self.fact(
                span,
                FactKind::AssociatedConstant,
                vec![constant.member.clone()],
                once(constant.receiver.clone())
                    .chain(
                        constant
                            .interface
                            .iter()
                            .map(|ty| Ty::interface((ty).clone())),
                    )
                    .collect(),
                cancel,
            )?;
        }
        if let Some(field) = table.expr_field(id) {
            self.fact(span, FactKind::Member, vec![field.clone()], vec![], cancel)?;
        }
        if let Some(init) = table.struct_init(id) {
            self.fact(
                span,
                FactKind::Construction,
                [init.structure.clone()]
                    .into_iter()
                    .chain(init.fields.iter().flatten().cloned())
                    .chain(init.base_fields.iter().cloned())
                    .collect(),
                vec![],
                cancel,
            )?;
        }
        if let Some(init) = table.enum_constructor(id) {
            self.fact(
                span,
                FactKind::Construction,
                [init.enumeration.clone()]
                    .into_iter()
                    .chain(init.variant.clone())
                    .collect(),
                vec![],
                cancel,
            )?;
        }
        if let Some(collection) = table.collection(id) {
            let mut types = vec![
                collection.receiver.clone(),
                Ty::interface(collection.constructor.clone()),
            ];
            if let Some(insertion) = &collection.insertion {
                types.push(Ty::interface(insertion.clone()));
            }
            self.fact(span, FactKind::Protocol, vec![], types, cancel)?;
        }
        if let Some(iteration) = table.iteration(id) {
            self.fact(
                span,
                FactKind::Protocol,
                vec![],
                vec![
                    Ty::interface(iteration.into_interface.clone()),
                    iteration.iterator.clone(),
                    Ty::interface(iteration.next_interface.clone()),
                    iteration.item.clone(),
                ],
                cancel,
            )?;
        }
        if let Some(propagation) = table.propagation(id) {
            for call in propagation.calls() {
                self.call(module, span, call, false, cancel)?;
            }
            self.fact(
                span,
                FactKind::Member,
                vec![propagation.failure_variant, propagation.success_variant],
                vec![propagation.return_type.clone()],
                cancel,
            )?;
        }
        if let Some((receiver, interface)) = table.callable_coercion(id) {
            self.fact(
                span,
                FactKind::Protocol,
                vec![],
                vec![receiver.clone(), Ty::interface(interface.clone())],
                cancel,
            )?;
        }
        if let Some(coercion) = table.interface_coercion(id) {
            let mut types = vec![
                coercion.concrete_type.clone(),
                Ty::interface(coercion.interface_type.clone()),
            ];
            let targets = match &coercion.implementation {
                ResolvedInterfaceImplementation::Declared {
                    declaration,
                    arguments,
                } => {
                    types.extend(arguments.iter().cloned());
                    vec![declaration.clone()]
                }
                ResolvedInterfaceImplementation::Bound { interface } => {
                    types.push(Ty::interface((interface).clone()));
                    vec![]
                }
                ResolvedInterfaceImplementation::Intrinsic
                | ResolvedInterfaceImplementation::Upcast => vec![],
            };
            let kind = match &coercion.implementation {
                ResolvedInterfaceImplementation::Declared { .. } => FactKind::DeclaredCoercion,
                ResolvedInterfaceImplementation::Bound { .. } => FactKind::BoundCoercion,
                ResolvedInterfaceImplementation::Intrinsic => FactKind::IntrinsicCoercion,
                ResolvedInterfaceImplementation::Upcast => FactKind::InterfaceUpcast,
            };
            self.fact(span, kind, targets, types, cancel)?;
        }
        match kind {
            ExprKind::Await { expr } => {
                let types = table
                    .expr_type(*expr)
                    .as_ref()
                    .cloned()
                    .into_iter()
                    .collect();
                self.fact(span, FactKind::Await, vec![], types, cancel)?;
            }
            ExprKind::Closure { .. } | ExprKind::AsyncBlock { .. } => {
                let creation = match kind {
                    ExprKind::AsyncBlock { .. } => FactKind::AsyncBlock,
                    ExprKind::Closure { is_async: true, .. } => FactKind::AsyncClosure,
                    _ => FactKind::Closure,
                };
                self.fact(span, creation, vec![], vec![], cancel)?;
                for capture in module.names.closure_captures(id) {
                    self.reference(module, span, capture.clone(), cancel)?;
                    self.body
                        .facts
                        .last_mut()
                        .ok_or(DefinitionReferenceError::InvalidContract)?
                        .kind = FactKind::Capture;
                }
            }
            ExprKind::Missing => return Err(DefinitionReferenceError::InvalidContract),
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn collect(
    module: &CheckedAnalysis,
    builders: &mut [BodyBuilder],
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let hir = &module.lowered.module.nodes;
    let table = module.typed.type_table();
    for body in builders {
        for (id, _) in hir.body_expression_sites(body.owner) {
            check_cancel(cancel)?;
            body.expression(module, id, &hir.expr(id).kind, cancel)?;
        }
        for (id, span) in hir.body_place_sites(body.owner) {
            check_cancel(cancel)?;
            if let Some(name) = module.names.place_resolution(id) {
                body.reference(module, span, name, cancel)?;
            }
            if let Some(ty) = table.place_type(id) {
                body.fact(span, FactKind::Type, vec![], vec![ty.clone()], cancel)?;
            }
            if let Some(field) = table.place_field(id) {
                body.fact(span, FactKind::Member, vec![field.clone()], vec![], cancel)?;
            }
            if let Some(interface) = table.place_index(id) {
                body.fact(
                    span,
                    FactKind::Protocol,
                    vec![],
                    vec![Ty::interface(interface.clone())],
                    cancel,
                )?;
            }
            if let Some((interface, method)) = table.place_index_write(id) {
                body.fact(
                    span,
                    FactKind::Protocol,
                    vec![method.clone()],
                    vec![Ty::interface(interface.clone())],
                    cancel,
                )?;
            }
        }
        for (id, span) in hir.body_type_ref_sites(body.owner) {
            check_cancel(cancel)?;
            let initializer = body.span;
            if span.start < initializer.start || span.end > initializer.end {
                continue;
            }
            if let Some(fact) = table.type_ref(id) {
                let target = match &fact.target {
                    Some(
                        ResolvedTypeTarget::Source(id) | ResolvedTypeTarget::AssociatedType(id),
                    ) => Some(id.clone()),
                    _ => None,
                };
                body.fact(
                    span,
                    FactKind::Type,
                    target.into_iter().collect(),
                    vec![fact.ty.clone()],
                    cancel,
                )?;
            }
            if let Some(interface) = table.constraint(id) {
                body.fact(
                    span,
                    FactKind::Protocol,
                    vec![],
                    vec![Ty::interface(interface.clone())],
                    cancel,
                )?;
            }
        }
        for (id, span) in hir.body_pattern_sites(body.owner) {
            check_cancel(cancel)?;
            // Empty field lists alone cannot distinguish a former binder
            // from an irrefutable reference to a unit constructor.
            let unit = match module.names.pattern_constructor(id) {
                Some(ResolvedName::UnitConstructor(owner)) => Some(owner.clone()),
                _ => None,
            };
            let targets = table
                .pattern_fields(id)
                .unwrap_or_default()
                .iter()
                .cloned()
                .chain(table.pattern_variant(id).cloned())
                .chain(unit)
                .collect();
            body.fact(span, FactKind::Member, targets, vec![], cancel)?;
        }
    }
    Ok(())
}
