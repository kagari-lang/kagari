//! Check trait applications against declarations in the linked dependency closure.
//! Local validation checks binder ownership and wire shape; this pass checks
//! referenced arity and members without an implicit standard-library catalog.

use crate::{
    declarations::{FnDecl, TraitDef, TypeDefKind},
    exec_types::proofs::ProofCatalog,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{
    GenericBound, NominalTy, Ty, TyKind,
    substitution::{MAX_TYPE_NODES, TypeTransformError},
};

pub struct ApplicationValidator<'a, F, G> {
    pub(crate) proofs: Option<&'a ProofCatalog<'a>>,
    lookup: F,
    nominal: G,
    cancel: &'a CancellationToken,
}

impl<'a, 'declaration, F, G> ApplicationValidator<'a, F, G>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    /// Linked applications use the proof scope of their defining module.
    /// Shape-only callers and exports that check obligations separately pass `None`.
    pub fn new(
        cancel: &'a CancellationToken,
        proofs: Option<&'a ProofCatalog<'a>>,
        lookup: F,
        nominal: G,
    ) -> Self {
        Self {
            proofs,
            lookup,
            nominal,
            cancel,
        }
    }

    /// Look up a trait in this validator's retained declaration closure.
    pub fn trait_declaration(&self, id: &DefinitionId) -> Option<&'declaration TraitDef> {
        (self.lookup)(id)
    }

    pub fn trait_application_contract(
        &self,
        applied: &NominalTy,
    ) -> Result<&'declaration TraitDef, TypeTransformError> {
        self.cancel
            .check()
            .map_err(|_| TypeTransformError::Cancelled)?;
        let record =
            (self.lookup)(&applied.declaration).ok_or(TypeTransformError::InvalidContract)?;
        if record.generic_params.len() != applied.arguments.len()
            || applied.associated_types.keys().any(|id| {
                !record
                    .associated_types
                    .iter()
                    .any(|member| member.declaration == *id && member.generic_params.is_empty())
            })
        {
            return Err(TypeTransformError::InvalidContract);
        }
        Ok(record)
    }

    pub fn validate_type(&self, ty: &Ty) -> Result<(), TypeTransformError> {
        let mut pending = vec![ty];
        let mut remaining = MAX_TYPE_NODES;
        while let Some(ty) = pending.pop() {
            self.cancel
                .check()
                .map_err(|_| TypeTransformError::Cancelled)?;
            if remaining == 0 {
                return Err(TypeTransformError::LimitExceeded);
            }
            remaining -= 1;
            match ty.kind() {
                TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                    return Err(TypeTransformError::InvalidContract);
                }
                TyKind::Projection {
                    receiver,
                    interface,
                    member,
                    arguments,
                } => {
                    let valid = self
                        .trait_application_contract(interface)?
                        .associated_types
                        .iter()
                        .any(|definition| {
                            definition.declaration == *member
                                && definition.generic_params.len() == arguments.len()
                        });
                    if !valid {
                        return Err(TypeTransformError::InvalidContract);
                    }
                    pending.push(receiver);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                    pending.extend(arguments);
                }
                TyKind::Trait(applied) => {
                    self.trait_application_contract(applied)?;
                    pending.extend(&applied.arguments);
                    pending.extend(applied.associated_types.values());
                }
                TyKind::NativeObject(applied) => {
                    let id = &applied.declaration;
                    let arity = applied.arguments.len();
                    let Some((TypeDefKind::NativeStorage(layout), expected)) = (self.nominal)(id)
                    else {
                        return Err(TypeTransformError::InvalidContract);
                    };
                    if arity != expected
                        || !applied.associated_types.is_empty()
                        || !layout.valid_for(id, arity)
                    {
                        return Err(TypeTransformError::InvalidContract);
                    }
                    pending.extend(&applied.arguments);
                }
                TyKind::Struct(applied) | TyKind::Enum(applied) => {
                    let (kind, arity) = (self.nominal)(&applied.declaration)
                        .ok_or(TypeTransformError::InvalidContract)?;
                    let expected = if matches!(ty.kind(), TyKind::Enum(_)) {
                        TypeDefKind::Enum
                    } else {
                        TypeDefKind::Struct
                    };
                    if kind != expected
                        || arity != applied.arguments.len()
                        || !applied.associated_types.is_empty()
                    {
                        return Err(TypeTransformError::InvalidContract);
                    }
                    pending.extend(&applied.arguments);
                }
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),
                TyKind::Builtin(_)
                | TyKind::Host(_)
                | TyKind::Parameter(_)
                | TyKind::SelfType(_) => {}
            }
            if pending.len() > remaining {
                return Err(TypeTransformError::LimitExceeded);
            }
        }
        Ok(())
    }

    /// The nominal itself may be an aggregate; callers validate its kind locally.
    pub fn nominal_arguments(&self, ty: &NominalTy) -> Result<(), TypeTransformError> {
        self.types(ty.arguments.iter().chain(ty.associated_types.values()))
    }

    pub fn trait_application(&self, ty: &NominalTy) -> Result<(), TypeTransformError> {
        self.trait_application_contract(ty)?;
        self.nominal_arguments(ty)
    }

    pub fn types<'ty>(
        &self,
        types: impl IntoIterator<Item = &'ty Ty>,
    ) -> Result<(), TypeTransformError> {
        for ty in types {
            self.validate_type(ty)?;
        }
        Ok(())
    }

    fn constraints(&self, constraints: &[NominalTy]) -> Result<(), TypeTransformError> {
        for constraint in constraints {
            self.trait_application(constraint)?;
        }
        Ok(())
    }

    pub fn bounds(&self, bounds: &[GenericBound]) -> Result<(), TypeTransformError> {
        for bound in bounds {
            self.validate_type(&bound.ty)?;
            self.constraints(&bound.constraints)?;
        }
        Ok(())
    }

    pub fn function(&self, function: &FnDecl) -> Result<(), TypeTransformError> {
        if !function.signature.return_type.within_wire_limits()
            || function
                .signature
                .params
                .iter()
                .any(|p| !p.ty.within_wire_limits())
        {
            return Err(TypeTransformError::LimitExceeded);
        }
        self.bounds(&function.signature.bounds)?;
        self.types(function.signature.params.iter().map(|p| &p.ty))?;
        self.validate_type(&function.signature.return_type)
    }

    pub fn trait_definition(&self, record: &TraitDef) -> Result<(), TypeTransformError> {
        self.bounds(&record.bounds)?;
        for parent in &record.supertraits {
            self.trait_application(parent)?;
        }
        for method in &record.methods {
            self.function(method)?;
        }
        self.types(record.associated_consts.iter().map(|member| &member.ty))?;
        for member in &record.associated_types {
            self.bounds(&member.parameter_bounds)?;
            self.constraints(&member.bounds)?;
        }
        Ok(())
    }
}
