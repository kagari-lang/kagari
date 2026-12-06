//! Rebuild the shared semantic records used in reload comparisons.
use super::{DefinitionNormalization, NormalizeDefinitions, map_entries, map_sequence};
use crate::declarations::{
    AssociatedConstDef, ConstDef, FieldDef, FnDecl, NativeDeclaration, TraitDef, TypeDeclaration,
    TypeDef,
    callable::CallableImplementation,
    path::{
        HostIndexSegmentDeclaration, HostPathDeclaration, HostPathInput,
        HostPathSegmentDeclaration, HostVirtualSegmentDeclaration, NativePathOperation,
    },
    script::ScriptExpr,
};
use kagari_base::identity::{definition::DefinitionId, references::DefinitionReferenceError};
use kagari_types::{
    callable::Signature,
    declaration::{AssociatedTypeDef, AssociatedTypeFamily, FnSignatureCore, Param, VariantDef},
    language::{conversion::ConversionAdapter, operation::NativeCallableRequirement},
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole},
        substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
    },
};
use std::collections::BTreeMap;

impl NormalizeDefinitions for FnDecl {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(FnDecl {
            host_policy: self.host_policy.clone(),
            method_policy: self.method_policy,
            implementation: self.implementation.normalize_definitions(mapper)?,
            signature: FnSignatureCore {
                name: self.signature.name.clone(),
                generic_params: map_sequence(&self.signature.generic_params, |value| {
                    (value).normalize_definitions(mapper)
                })?,
                bounds: map_sequence(&self.signature.bounds, |value| {
                    (value).normalize_definitions(mapper)
                })?,
                params: map_sequence(&self.signature.params, |value| {
                    (value).normalize_definitions(mapper)
                })?,
                return_type: self.signature.return_type.normalize_definitions(mapper)?,
            },
        })
    }
}

impl NormalizeDefinitions for Param {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(Param {
            name: self.name.clone(),
            ty: self.ty.normalize_definitions(mapper)?,
            mutable: self.mutable,
        })
    }
}

impl NormalizeDefinitions for ConstDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(ConstDef {
            name: self.name.clone(),
            ty: self.ty.normalize_definitions(mapper)?,
            value: self.value.clone(),
        })
    }
}

impl NormalizeDefinitions for TypeDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(TypeDef {
            name: self.name.clone(),
            kind: self.kind,
            generic_params: map_sequence(&self.generic_params, |value| {
                (value).normalize_definitions(mapper)
            })?,
            bounds: map_sequence(&self.bounds, |value| (value).normalize_definitions(mapper))?,
            fields: map_sequence(&self.fields, |value| (value).normalize_definitions(mapper))?,
            variants: map_sequence(&self.variants, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl NormalizeDefinitions for FieldDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(FieldDef {
            host_policy: self.host_policy,
            visibility: self.visibility,
            name: self.name.clone(),
            ty: self.ty.normalize_definitions(mapper)?,
            mutable: self.mutable,
        })
    }
}

impl NormalizeDefinitions for VariantDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(VariantDef {
            reports_failure: self.reports_failure,
            shape: self.shape.clone(),
            name: self.name.clone(),
            payload: map_sequence(&self.payload, |value| (value).normalize_definitions(mapper))?,
        })
    }
}

impl NormalizeDefinitions for TraitDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(TraitDef {
            conversion_adapter: self
                .conversion_adapter
                .as_ref()
                .map(|adapter| adapter.normalize_definitions(mapper))
                .transpose()?,
            associated_consts: map_sequence(&self.associated_consts, |value| {
                (value).normalize_definitions(mapper)
            })?,
            name: self.name.clone(),
            supertraits: map_sequence(&self.supertraits, |value| {
                (value).normalize_definitions(mapper)
            })?,
            generic_params: map_sequence(&self.generic_params, |value| {
                (value).normalize_definitions(mapper)
            })?,
            bounds: map_sequence(&self.bounds, |value| (value).normalize_definitions(mapper))?,
            methods: map_sequence(&self.methods, |value| (value).normalize_definitions(mapper))?,
            associated_types: map_sequence(&self.associated_types, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl NormalizeDefinitions for AssociatedConstDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(AssociatedConstDef {
            declaration: mapper.reference(&self.declaration)?,
            ty: self.ty.normalize_definitions(mapper)?,
            default_value: self.default_value.clone(),
        })
    }
}

impl NormalizeDefinitions for AssociatedTypeDef {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(AssociatedTypeDef {
            generic_params: map_sequence(&self.generic_params, |value| {
                (value).normalize_definitions(mapper)
            })?,
            parameter_bounds: map_sequence(&self.parameter_bounds, |value| {
                (value).normalize_definitions(mapper)
            })?,
            declaration: mapper.reference(&self.declaration)?,
            bounds: map_sequence(&self.bounds, |value| (value).normalize_definitions(mapper))?,
        })
    }
}

impl NormalizeDefinitions for AssociatedTypeFamily {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(AssociatedTypeFamily {
            declaration: mapper.reference(&self.declaration)?,
            generic_params: map_sequence(&self.generic_params, |value| {
                (value).normalize_definitions(mapper)
            })?,
            bounds: map_sequence(&self.bounds, |value| (value).normalize_definitions(mapper))?,
            value: self.value.normalize_definitions(mapper)?,
        })
    }
}

impl NormalizeDefinitions for NativeDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(NativeDeclaration {
            path_operation: self
                .path_operation
                .as_ref()
                .map(|op| op.normalize_definitions(mapper))
                .transpose()?,
            concrete_result: self
                .concrete_result
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            declaration: mapper.reference(&self.declaration)?,
            function: self.function.normalize_definitions(mapper)?,
            callable_requirements: map_sequence(&self.callable_requirements, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl NormalizeDefinitions for TypeDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(Self {
            declaration: mapper.reference(&self.declaration)?,
            definition: self.definition.normalize_definitions(mapper)?,
        })
    }
}

impl NormalizeDefinitions for NativeCallableRequirement {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(NativeCallableRequirement {
            receiver: self.receiver.normalize_definitions(mapper)?,
            interface: self.interface.normalize_definitions(mapper)?,
            member: mapper.reference(&self.member)?,
            arguments: map_sequence(&self.arguments, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl NormalizeDefinitions for NativePathOperation {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            kind: self.kind,
            path: self.path.normalize_definitions(mapper)?,
        })
    }
}

impl NormalizeDefinitions for HostPathDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(HostPathDeclaration {
            root: mapper.reference(&self.root)?,
            segments: map_sequence(&self.segments, |value| {
                (value).normalize_definitions(mapper)
            })?,
            access: self.access,
            schema_epoch: self.schema_epoch,
        })
    }
}

impl NormalizeDefinitions for HostPathSegmentDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(match self {
            Self::Field(field0) => HostPathSegmentDeclaration::Field(mapper.reference(field0)?),
            Self::Index(field0) => {
                HostPathSegmentDeclaration::Index((field0).normalize_definitions(mapper)?)
            }
            Self::Virtual(field0) => {
                HostPathSegmentDeclaration::Virtual((field0).normalize_definitions(mapper)?)
            }
        })
    }
}

impl NormalizeDefinitions for HostIndexSegmentDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(HostIndexSegmentDeclaration {
            slot: self.slot,
            collection: self.collection.normalize_definitions(mapper)?,
            index: self.index.normalize_definitions(mapper)?,
            result: self.result.normalize_definitions(mapper)?,
            access: self.access,
        })
    }
}

impl NormalizeDefinitions for HostVirtualSegmentDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(HostVirtualSegmentDeclaration {
            name: self.name.clone(),
            result: self.result.normalize_definitions(mapper)?,
            access: self.access,
        })
    }
}

impl NormalizeDefinitions for HostPathInput {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(match self {
            Self::Field { owner, mutable } => HostPathInput::Field {
                owner: owner.normalize_definitions(mapper)?,
                mutable: *mutable,
            },
            Self::Index {
                slot,
                collection,
                index,
            } => HostPathInput::Index {
                slot: *(slot),
                collection: (collection).normalize_definitions(mapper)?,
                index: (index).normalize_definitions(mapper)?,
            },
            Self::Virtual { name } => HostPathInput::Virtual {
                name: (name).clone(),
            },
        })
    }
}

impl NormalizeDefinitions for CallableImplementation {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(match self {
            Self::Required => CallableImplementation::Required,
            Self::Script => CallableImplementation::Script,
            Self::Native(field0) => CallableImplementation::Native(mapper.reference(field0)?),
        })
    }
}

impl NormalizeDefinitions for Signature {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(Signature {
            params: map_sequence(&self.params, |value| (value).normalize_definitions(mapper))?,
            result: self.result.normalize_definitions(mapper)?,
        })
    }
}

impl NormalizeDefinitions for NominalTy {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(NominalTy {
            declaration: mapper.reference(&self.declaration)?,
            arguments: map_sequence(&self.arguments, |value| {
                (value).normalize_definitions(mapper)
            })?,
            associated_types: map_entries(
                self.associated_types.len(),
                self.associated_types.iter().map(|(key, value)| {
                    Ok((
                        mapper.reference(key)?,
                        (value).normalize_definitions(mapper)?,
                    ))
                }),
            )?,
        })
    }
}

impl NormalizeDefinitions for BinderOwner {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        match self {
            Self::Authored(id) => Ok(mapper.reference(id)?.into()),
            Self::Tuple(tuple) => {
                if !self.within_limits() {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                let root = DefinitionId::root(tuple.module.clone())
                    .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
                let placement = mapper.reference(&root)?;
                if !placement.is_root() {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                let role = match &tuple.role {
                    TupleBinderRole::Helper => TupleBinderRole::Helper,
                    TupleBinderRole::Table => TupleBinderRole::Table,
                    TupleBinderRole::Wrapper(member) => {
                        TupleBinderRole::Wrapper(mapper.reference(member)?)
                    }
                };
                let owner = Self::Tuple(Box::new(TupleBinder {
                    module: placement.module().clone(),
                    protocol: tuple.protocol,
                    arity: tuple.arity,
                    role,
                }));
                owner
                    .within_limits()
                    .then_some(owner)
                    .ok_or(DefinitionReferenceError::InvalidContract)
            }
        }
    }
}

impl NormalizeDefinitions for GenericParam {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        if matches!(&self.owner, BinderOwner::Tuple(tuple) if self.position >= tuple.arity as usize)
        {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        Ok(GenericParam {
            owner: self.owner.normalize_definitions(mapper)?,
            position: self.position,
        })
    }
}

impl NormalizeDefinitions for GenericBound {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(GenericBound {
            ty: self.ty.normalize_definitions(mapper)?,
            constraints: map_sequence(&self.constraints, |value| {
                (value).normalize_definitions(mapper)
            })?,
        })
    }
}

impl NormalizeDefinitions for ScriptExpr {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        self.validate_shape(mapper.cancellation())?;
        normalize_script(self, mapper)
    }
}

fn normalize_script(
    value: &ScriptExpr,
    mapper: &mut DefinitionNormalization<'_>,
) -> Result<ScriptExpr, DefinitionReferenceError> {
    mapper.check()?;
    Ok(match value {
        ScriptExpr::Name(name) => ScriptExpr::Name(name.clone()),
        ScriptExpr::Definition(id) => ScriptExpr::Definition(mapper.reference(id)?),
        ScriptExpr::TraitMethod {
            receiver,
            interface,
            member,
        } => ScriptExpr::TraitMethod {
            receiver: receiver.normalize_definitions(mapper)?,
            interface: interface.normalize_definitions(mapper)?,
            member: mapper.reference(member)?,
        },
        ScriptExpr::Call {
            callee,
            type_arguments,
            arguments,
        } => ScriptExpr::Call {
            callee: Box::new(normalize_script(callee, mapper)?),
            type_arguments: type_arguments
                .iter()
                .map(|ty| ty.normalize_definitions(mapper))
                .collect::<Result<_, _>>()?,
            arguments: arguments
                .iter()
                .map(|expr| normalize_script(expr, mapper))
                .collect::<Result<_, _>>()?,
        },
    })
}

impl NormalizeDefinitions for Ty {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        if !self.within_wire_limits() {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        Types {
            normalization,
            remaining: MAX_TYPE_NODES,
        }
        .ty(self, 1)
    }
}

struct Types<'a, 'b> {
    normalization: &'a mut DefinitionNormalization<'b>,
    remaining: usize,
}

impl Types<'_, '_> {
    fn ty(&mut self, ty: &Ty, depth: usize) -> Result<Ty, DefinitionReferenceError> {
        self.normalization.check()?;
        if depth > MAX_TYPE_DEPTH || self.remaining == 0 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        self.remaining -= 1;
        Ok(match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            TyKind::Host(id) => Ty::host(self.normalization.reference(id)?),
            TyKind::SelfType(id) => Ty::self_type(self.normalization.reference(id)?),
            TyKind::Parameter(GenericParam { owner, position }) => Ty::parameter(GenericParam {
                owner: owner.normalize_definitions(self.normalization)?,
                position: *position,
            }),
            TyKind::Builtin(value) => Ty::builtin(*value),
            TyKind::Tuple(types) => Ty::tuple(self.many(types, depth + 1)?),
            TyKind::Function { params, result } => Ty::new(TyKind::Function {
                params: self.many(params, depth + 1)?,
                result: Box::new(self.ty(result, depth + 1)?),
            }),
            TyKind::Array(ty) => Ty::array(Box::new(self.ty(ty, depth + 1)?)),

            TyKind::Range(ty, kind) => Ty::range(Box::new(self.ty(ty, depth + 1)?), *kind),
            TyKind::Struct(ty) => Ty::structure(self.nominal(ty, depth)?),
            TyKind::NativeObject(ty) => Ty::native_object(self.nominal(ty, depth)?),
            TyKind::Enum(ty) => Ty::enumeration(self.nominal(ty, depth)?),
            TyKind::Trait(ty) => Ty::interface(self.nominal(ty, depth)?),

            TyKind::Projection {
                arguments,
                receiver,
                interface,
                member,
            } => Ty::new(TyKind::Projection {
                arguments: self.many(arguments, depth + 1)?,
                receiver: Box::new(self.ty(receiver, depth + 1)?),
                interface: Box::new(self.nominal(interface, depth)?),
                member: self.normalization.reference(member)?,
            }),
        })
    }

    fn many(&mut self, types: &[Ty], depth: usize) -> Result<Vec<Ty>, DefinitionReferenceError> {
        types.iter().map(|ty| self.ty(ty, depth)).collect()
    }

    fn nominal(
        &mut self,
        ty: &NominalTy,
        depth: usize,
    ) -> Result<NominalTy, DefinitionReferenceError> {
        let mut associated_types = BTreeMap::new();
        for (member, output) in &ty.associated_types {
            if associated_types
                .insert(
                    self.normalization.reference(member)?,
                    self.ty(output, depth + 1)?,
                )
                .is_some()
            {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
        Ok(NominalTy {
            declaration: self.normalization.reference(&ty.declaration)?,
            arguments: self.many(&ty.arguments, depth + 1)?,
            associated_types,
        })
    }
}

impl NormalizeDefinitions for ConversionAdapter {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            method: normalization.reference(&self.method)?,
            error: normalization.reference(&self.error)?,
            result: normalization.reference(&self.result)?,
        })
    }
}
