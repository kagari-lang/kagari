//! Select a method recipe after substituting the caller's checked arguments.
//!
//! Recipes contain no MIR values. Emission owns operand evaluation and control flow;
//! this planner owns implementation search, native/default selection and call evidence.

use crate::source::{
    lower::{
        MirLoweringError,
        instances::{InstancePlanner, constructions::BoundEvidence},
    },
    types,
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive,
    call_contracts::interface::{InterfaceCallContract, TypeNormalization},
    numeric_exec::{NumericConversion, NumericOperation},
    operations::{BinaryOp, UnaryOp},
};
use kagari_hir::hir::expr::ops::BinaryOp as HirBinaryOp;
use kagari_mir::instruction::CallTarget;
use kagari_sema::{
    aggregates::traits::MethodDefault,
    callable::AppliedCallSignature,
    language::semantics as traits,
    resolver::resolved::ResolvedName,
    typeck::GenericBounds,
    types::{TyExt, TypeSubstitution},
};
use kagari_types::{
    conversion,
    integer::IntegerOp,
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use std::slice;

pub(crate) struct MethodApplication<'a> {
    pub interface: &'a NominalTy,
    pub receiver: &'a Ty,
    pub method: &'a DefinitionId,
    pub arguments: &'a [Ty],
}

pub(crate) struct MethodPlan {
    pub result: Ty,
    pub operation: MethodOperation,
}

pub(crate) enum MethodOperation {
    Call(CallTarget),
    /// A function value receives the unpacked tuple elements.
    Callable {
        params: Vec<Ty>,
    },
    Identity,
    Protocol {
        protocol: Protocol,
        receiver: Ty,
    },
    Convert(NumericConversion),
    Numeric(NumericOperation),
    NegateSmallInteger(NumericOperation),
    Binary(BinaryOp),
    Unary(UnaryOp),
    Index,
}

impl InstancePlanner<'_> {
    pub(super) fn enqueue_interface_method(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("concrete interface slot application");
        if !arguments.iter().all(Ty::is_concrete) {
            return Err(invalid());
        }
        let implementation = declaration
            .parent()
            .and_then(|owner| self.catalog.implementation_signature(owner));
        let parameters =
            if let Some((implementation, method)) = self.catalog.default_method(declaration) {
                let contract = self.catalog.trait_(&method.owner).ok_or_else(invalid)?;
                implementation.generic_params.len() + method.generic_params.len()
                    - contract.generic_params.len()
            } else if let Some(function) = self.native_function(declaration) {
                function.generic_params.len()
            } else {
                let Some(ResolvedName::Function(function)) = self
                    .module
                    .environment()
                    .declarations()
                    .definition_target(declaration)
                else {
                    return Err(invalid());
                };
                self.module
                    .environment()
                    .signatures()
                    .function(function)
                    .ok_or(MirLoweringError::MissingTypedFunction(function))?
                    .generic_params
                    .len()
            };
        if arguments.len() != parameters {
            if arguments.len() < parameters
                && implementation.is_some_and(|implementation| {
                    arguments.len() == implementation.generic_params.len()
                })
            {
                // Method-local binders belong to static calls, not table applications.
                return Ok(());
            }
            return Err(invalid());
        }
        if self.native_declaration(declaration).is_some() {
            self.prepare_native_slot(declaration, arguments, span)?;
        } else {
            self.enqueue_declaration(declaration, arguments.to_vec(), span)?;
        }
        Ok(())
    }

    /// Preserve associated projections that disappear while applying a method's
    /// checked signature. Executable verification rechecks these equalities.
    fn method_normalizations(
        &self,
        method: &DefinitionId,
        interface: &NominalTy,
        receiver: &Ty,
        arguments: &[Ty],
    ) -> Result<Vec<TypeNormalization>, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("interface signature normalization");
        let signature = self.catalog.trait_method(method).ok_or_else(invalid)?;
        if signature.generic_params.len() != interface.arguments.len() + arguments.len() {
            return Err(invalid());
        }
        let mut substitution: TypeSubstitution = signature
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().chain(arguments).cloned())
            .collect();
        substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
        let mut facts = Vec::new();
        for ty in signature
            .params
            .iter()
            .filter(|param| param.name != "self")
            .map(|param| &param.ty)
            .chain([&signature.return_type])
        {
            let source = ty
                .substitute(&substitution)
                .with_associated_types(interface, receiver);
            let result = self.encode_type(&self.catalog.normalize_type(&source));
            let source = self.encode_type(&source);
            if source != result
                && !facts
                    .iter()
                    .any(|fact: &TypeNormalization| fact.source == source)
            {
                facts.push(TypeNormalization { source, result });
            }
        }
        Ok(facts)
    }

    /// Supply the member operations promised by receiver and method bounds.
    /// Receiver implementations may differ, so this follows the declaration's
    /// bounds rather than inspecting one selected default body.
    fn method_evidence(
        &mut self,
        method: &DefinitionId,
        interface: &NominalTy,
        receiver: &Ty,
        arguments: &[Ty],
        span: Span,
    ) -> Result<BoundEvidence, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("generic method operation environment");
        let signature = self.catalog.trait_method(method).ok_or_else(invalid)?;
        let trait_ = self
            .catalog
            .trait_(&interface.declaration)
            .ok_or_else(invalid)?;
        let mut substitution: TypeSubstitution = signature
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().chain(arguments).cloned())
            .collect();
        substitution.insert_receiver(trait_.id.clone(), receiver.clone());
        let mut bounds = trait_.bounds.clone();
        for (ty, constraints) in &signature.bounds {
            bounds
                .entry(ty.clone())
                .or_default()
                .extend(constraints.iter().cloned());
        }
        if matches!((receiver).kind(), TyKind::Trait(_))
            && let Some(targets) = bounds.get_mut(&Ty::self_type(interface.declaration.clone()))
        {
            targets.retain(|required| {
                let TyKind::Trait(required) = Ty::interface(required.clone())
                    .substitute(&substitution)
                    .with_associated_types(interface, receiver)
                    .into_kind()
                else {
                    unreachable!()
                };
                !interface.satisfies(&required)
            });
        }
        let bounds = bounds
            .into_iter()
            .map(|(ty, targets)| {
                (
                    ty.with_associated_types(
                        interface,
                        &Ty::self_type(interface.declaration.clone()),
                    ),
                    targets
                        .into_iter()
                        .map(|required| {
                            let TyKind::Trait(required) = Ty::interface(required)
                                .with_associated_types(
                                    interface,
                                    &Ty::self_type(interface.declaration.clone()),
                                )
                                .into_kind()
                            else {
                                unreachable!()
                            };
                            required
                        })
                        .collect(),
                )
            })
            .collect();
        self.bound_evidence(&bounds, &substitution, span)
    }

    pub(crate) fn method_plan(
        &mut self,
        application: MethodApplication<'_>,
        substitution: &TypeSubstitution,
        bounds: &GenericBounds,
        span: Span,
    ) -> Result<MethodPlan, MirLoweringError> {
        let MethodApplication {
            interface,
            receiver,
            method,
            arguments: method_arguments,
        } = application;
        let arguments = self.arguments(method_arguments, substitution, span)?;
        let receiver = self
            .arguments(slice::from_ref(receiver), substitution, span)?
            .remove(0);
        let TyKind::Trait(interface) = self
            .arguments(&[Ty::interface(interface.clone())], substitution, span)?
            .remove(0)
            .into_kind()
        else {
            unreachable!()
        };
        self.applied_method_plan(interface, receiver, method, &arguments, bounds, span)
    }

    fn applied_method_plan(
        &mut self,
        mut interface: NominalTy,
        receiver: Ty,
        method: &DefinitionId,
        arguments: &[Ty],
        bounds: &GenericBounds,
        span: Span,
    ) -> Result<MethodPlan, MirLoweringError> {
        self.check()?;
        if !receiver.is_concrete()
            || !interface
                .arguments
                .iter()
                .chain(interface.associated_types.values())
                .chain(arguments)
                .all(Ty::is_concrete)
        {
            return Err(MirLoweringError::MissingBinding(
                "concrete method application",
            ));
        }

        let protocol = Protocol::from_definition(&interface.declaration);
        if protocol == Some(Protocol::Fn)
            && let TyKind::Function { params, result } = receiver.kind()
        {
            return Ok(MethodPlan {
                result: *result.clone(),
                operation: MethodOperation::Callable {
                    params: params.clone(),
                },
            });
        }
        let parents = if let TyKind::Trait(child) = receiver.kind() {
            self.catalog
                .interface_closure(child, &receiver, &self.options.cancel)?
        } else {
            Vec::new()
        };
        if let Some(parent) = parents.iter().find(|parent| parent.satisfies(&interface)) {
            interface = parent.clone();
        }
        let signature = self
            .catalog
            .trait_method(method)
            .ok_or(MirLoweringError::MissingBinding("operator signature"))?
            .clone();

        let contract = self
            .catalog
            .trait_(&interface.declaration)
            .ok_or(MirLoweringError::MissingBinding("operator trait"))?;
        let local_parameters = &signature.generic_params[contract.generic_params.len()..];
        if local_parameters.len() != arguments.len() {
            return Err(MirLoweringError::MissingBinding("method arguments"));
        }
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .chain(
                local_parameters
                    .iter()
                    .cloned()
                    .zip(arguments.iter().cloned()),
            )
            .collect();
        substitution.insert_receiver(contract.id.clone(), receiver.clone());
        let instantiate = |ty: &Ty| {
            self.catalog.normalize_type(
                &ty.with_self(&contract.id, &receiver)
                    .substitute(&substitution)
                    .with_associated_types(&interface, &receiver),
            )
        };
        let result = instantiate(&signature.return_type);
        let params = signature
            .params
            .iter()
            .map(|param| instantiate(&param.ty))
            .collect::<Vec<_>>();
        // An interface value can itself implement another trait (e.g. identity
        // Iterable for Iterator). Only its own inherited slots use its vtable.
        if parents.contains(&interface) {
            if !arguments.is_empty() {
                return Err(MirLoweringError::MissingBinding(
                    "fixed interface method slot",
                ));
            }
            let evidence = self.method_evidence(method, &interface, &receiver, arguments, span)?;
            let normalizations =
                self.method_normalizations(method, &interface, &receiver, arguments)?;
            return Ok(MethodPlan {
                result,
                operation: MethodOperation::Call(CallTarget::InterfaceMethod(Box::new(
                    InterfaceCallContract {
                        constructions: evidence.constructions,
                        normalizations,
                        receiver: None,
                        operations: evidence.operations,
                        arguments: vec![],
                        interface: self.encode_nominal(&interface),
                        method_slot: signature.slot as u32,
                    },
                ))),
            });
        }
        if let TyKind::Builtin(input) = receiver.kind() {
            let op = match protocol {
                Some(Protocol::BitAnd) => Some(IntegerOp::BitAnd),
                Some(Protocol::BitOr) => Some(IntegerOp::BitOr),
                Some(Protocol::BitXor) => Some(IntegerOp::BitXor),
                Some(Protocol::Shl) => Some(IntegerOp::Shl),
                Some(Protocol::Shr) => Some(IntegerOp::Shr),
                Some(Protocol::Not) if input.integer_layout().is_some() => Some(IntegerOp::BitNot),
                _ => None,
            };
            if let Some(op) = op {
                let rhs = match (interface.arguments.first()).map(Ty::kind) {
                    Some(TyKind::Builtin(rhs)) => Some(*rhs),
                    None => None,
                    _ => return Err(MirLoweringError::MissingBinding("numeric rhs type")),
                };
                let operation = NumericOperation {
                    op,
                    input: *input,
                    rhs,
                };
                operation
                    .contract()
                    .ok_or(MirLoweringError::MissingBinding("numeric contract"))?;
                return Ok(MethodPlan {
                    result,
                    operation: MethodOperation::Numeric(operation),
                });
            }
        }
        let implementation = self.implementation_method(method, &interface, &receiver, bounds)?;
        if let Some(protocol) = protocol
            && protocol.equality_protocol()
            && !matches!((receiver).kind(), TyKind::Trait(_) | TyKind::Parameter(_))
            && implementation.is_none()
        {
            return Ok(MethodPlan {
                result,
                operation: MethodOperation::Protocol { protocol, receiver },
            });
        }
        if signature.default == Some(MethodDefault::Native) && implementation.is_none() {
            return self.native_default_plan(&receiver, &interface, method, arguments, span);
        }
        if protocol == Some(Protocol::From) {
            if interface.arguments.as_slice() == [receiver.clone()] {
                return Ok(MethodPlan {
                    result,
                    operation: MethodOperation::Identity,
                });
            }
            if let [source] = interface.arguments.as_slice()
                && let (TyKind::Builtin(target), TyKind::Builtin(source)) =
                    (receiver.kind(), source.kind())
                && conversion::lossless_from(*source, *target)
            {
                let conversion = NumericConversion {
                    source: *source,
                    target: *target,
                };
                conversion
                    .contract()
                    .ok_or(MirLoweringError::MissingBinding(
                        "numeric conversion contract",
                    ))?;
                return Ok(MethodPlan {
                    result,
                    operation: MethodOperation::Convert(conversion),
                });
            }
        }
        if let Some((declaration, mut implementation_arguments)) = implementation {
            implementation_arguments.extend_from_slice(arguments);
            if self.native_declaration(&declaration).is_some() {
                return self.native_implementation_plan(
                    &declaration,
                    &implementation_arguments,
                    &receiver,
                    &AppliedCallSignature {
                        params,
                        return_type: result,
                    },
                    span,
                );
            }
            let target = self.direct_call(
                declaration,
                &implementation_arguments,
                &AppliedCallSignature {
                    params,
                    return_type: result.clone(),
                },
                &Default::default(),
                span,
            )?;
            return Ok(MethodPlan {
                result,
                operation: MethodOperation::Call(target),
            });
        }
        if protocol == Some(Protocol::Iterable)
            && result == receiver
            && traits::iterator_requirement(self.catalog, &interface, &receiver).is_some_and(
                |required| {
                    traits::intrinsic_applies(
                        &required,
                        &receiver,
                        self.catalog,
                        &Default::default(),
                        &self.options.cancel,
                    )
                },
            )
        {
            return Ok(MethodPlan {
                result,
                operation: MethodOperation::Identity,
            });
        }
        let operation = match protocol {
            Some(protocol) if protocol.binary_operator() => {
                let (op, source_op) = match protocol {
                    Protocol::Add => (BinaryOp::Add, HirBinaryOp::Add),
                    Protocol::Sub => (BinaryOp::Sub, HirBinaryOp::Sub),
                    Protocol::Mul => (BinaryOp::Mul, HirBinaryOp::Mul),
                    Protocol::Div => (BinaryOp::Div, HirBinaryOp::Div),
                    Protocol::Rem => (BinaryOp::Rem, HirBinaryOp::Rem),
                    _ => unreachable!(),
                };
                if let TyKind::Builtin(
                    input @ (BuiltinType::I8
                    | BuiltinType::I16
                    | BuiltinType::U8
                    | BuiltinType::U16
                    | BuiltinType::U32),
                ) = receiver.kind()
                {
                    MethodOperation::Numeric(
                        types::lower_numeric_operation(source_op, *input, *input)
                            .expect("checked integer arithmetic"),
                    )
                } else {
                    MethodOperation::Binary(op)
                }
            }
            Some(protocol @ (Protocol::Neg | Protocol::Not)) => {
                if protocol == Protocol::Neg
                    && let TyKind::Builtin(input @ (BuiltinType::I8 | BuiltinType::I16)) =
                        receiver.kind()
                {
                    MethodOperation::NegateSmallInteger(NumericOperation {
                        op: IntegerOp::CheckedSub,
                        input: *input,
                        rhs: Some(*input),
                    })
                } else {
                    MethodOperation::Unary(if protocol == Protocol::Neg {
                        UnaryOp::Neg
                    } else {
                        UnaryOp::Not
                    })
                }
            }
            Some(Protocol::Index) => MethodOperation::Index,
            Some(Protocol::PartialOrd) => MethodOperation::Call(CallTarget::RuntimePrimitive(
                RuntimePrimitive::ValuePartialCmp,
            )),
            Some(Protocol::Ord) => {
                MethodOperation::Call(CallTarget::RuntimePrimitive(RuntimePrimitive::ValueCmp))
            }
            Some(Protocol::Debug) => {
                MethodOperation::Call(CallTarget::RuntimePrimitive(RuntimePrimitive::ValueDebug))
            }
            Some(Protocol::Display) => {
                MethodOperation::Call(CallTarget::RuntimePrimitive(RuntimePrimitive::ValueDisplay))
            }
            _ => return Err(MirLoweringError::MissingBinding("builtin operator")),
        };
        Ok(MethodPlan { result, operation })
    }
}
