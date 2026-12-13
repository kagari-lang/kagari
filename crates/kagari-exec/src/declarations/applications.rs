//! Check trait applications against declarations in the linked dependency closure.
//! Local validation checks binder ownership and wire shape; this pass checks
//! referenced arity and members without an implicit standard-library catalog.

use crate::declarations::{
    FnDecl, TraitDef, TypeDefKind, module::ModuleDecl, native::NativeStorageLayout,
    script::ScriptExpr,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{
    GenericBound, NominalTy, Ty, TyKind,
    substitution::{MAX_TYPE_NODES, TypeTransformError},
};

/// Representation required by a structured signature before lowering to a source type reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceTypeKind<'a> {
    Struct,
    Enum,
    Host,
    NativeStorage,
    Trait,
    AssociatedType(&'a DefinitionId),
}

type SourceTypeLookup<'a> = dyn Fn(&DefinitionId, SourceTypeKind<'_>, usize) -> bool + 'a;

pub struct ApplicationValidator<'a, F, G> {
    lookup: F,
    nominal: G,
    cancel: &'a CancellationToken,
    source_type: Option<&'a SourceTypeLookup<'a>>,
}

impl<'a, 'declaration, F, G> ApplicationValidator<'a, F, G>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    pub fn new(cancel: &'a CancellationToken, lookup: F, nominal: G) -> Self {
        Self {
            lookup,
            nominal,
            cancel,
            source_type: None,
        }
    }

    /// Validate Host types and admit external applications only against selected source headers.
    pub fn for_registration(
        mut self,
        source_type: &'a dyn Fn(&DefinitionId, SourceTypeKind<'_>, usize) -> bool,
    ) -> Self {
        self.source_type = Some(source_type);
        self
    }

    fn matches_source(&self, id: &DefinitionId, kind: SourceTypeKind<'_>, arity: usize) -> bool {
        self.source_type
            .is_some_and(|source| source(id, kind, arity))
    }

    fn source_trait(&self, ty: &NominalTy) -> bool {
        self.matches_source(&ty.declaration, SourceTypeKind::Trait, ty.arguments.len())
            && ty.associated_types.keys().all(|member| {
                self.matches_source(member, SourceTypeKind::AssociatedType(&ty.declaration), 0)
            })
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
                    let valid = if self.source_trait(interface) {
                        self.matches_source(
                            member,
                            SourceTypeKind::AssociatedType(&interface.declaration),
                            arguments.len(),
                        )
                    } else {
                        self.trait_application_contract(interface)?
                            .associated_types
                            .iter()
                            .any(|definition| {
                                definition.declaration == *member
                                    && definition.generic_params.len() == arguments.len()
                            })
                    };
                    if !valid {
                        return Err(TypeTransformError::InvalidContract);
                    }
                    pending.push(receiver);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                    pending.extend(arguments);
                }
                TyKind::Trait(applied) => {
                    if !self.source_trait(applied) {
                        self.trait_application_contract(applied)?;
                    }
                    pending.extend(&applied.arguments);
                    pending.extend(applied.associated_types.values());
                }
                TyKind::Struct(applied) | TyKind::Enum(applied)
                    if applied.associated_types.is_empty()
                        && self.matches_source(
                            &applied.declaration,
                            if matches!(ty.kind(), TyKind::Struct(_)) {
                                SourceTypeKind::Struct
                            } else {
                                SourceTypeKind::Enum
                            },
                            applied.arguments.len(),
                        ) =>
                {
                    pending.extend(&applied.arguments);
                    pending.extend(applied.associated_types.values());
                }
                TyKind::NativeObject(applied) => {
                    let id = &applied.declaration;
                    let arity = applied.arguments.len();
                    let layout = if self.matches_source(id, SourceTypeKind::NativeStorage, arity) {
                        NativeStorageLayout::from_definition(id)
                    } else if let Some((TypeDefKind::NativeStorage(layout), expected)) =
                        (self.nominal)(id)
                        && arity == expected
                    {
                        layout
                    } else {
                        return Err(TypeTransformError::InvalidContract);
                    };
                    if !applied.associated_types.is_empty() || !layout.valid_for(id, arity) {
                        return Err(TypeTransformError::InvalidContract);
                    }
                    pending.extend(&applied.arguments);
                }
                TyKind::Struct(applied) | TyKind::Enum(applied) => {
                    let (kind, arity) = (self.nominal)(&applied.declaration)
                        .ok_or(TypeTransformError::InvalidContract)?;
                    let expected = if matches!((ty).kind(), TyKind::Enum(_)) {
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
                    pending.extend(applied.associated_types.values());
                }
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

                TyKind::Host(id)
                    if self.source_type.is_some()
                        && !self.matches_source(id, SourceTypeKind::Host, 0) =>
                {
                    if !matches!((self.nominal)(id), Some((TypeDefKind::Host(_), 0))) {
                        return Err(TypeTransformError::InvalidContract);
                    }
                }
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
        if !self.source_trait(ty) {
            self.trait_application_contract(ty)?;
        }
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

    /// Check the complete structured signature surface, not just native entrypoints.
    pub fn module(&self, module: &ModuleDecl) -> Result<(), TypeTransformError> {
        for ty in &module.types {
            self.bounds(&ty.bounds)?;
            self.types(
                ty.fields
                    .iter()
                    .map(|f| &f.ty)
                    .chain(ty.variants.iter().flat_map(|v| &v.payload)),
            )?;
        }
        for item in &module.traits {
            self.trait_definition(item)?;
        }
        for implementation in &module.implementations {
            self.validate_type(&implementation.for_type)?;
            self.bounds(&implementation.bounds)?;
            if let Some(interface) = &implementation.trait_type {
                self.trait_application(interface)?;
            }
            for method in &implementation.methods {
                self.function(method)?;
            }
        }
        for function in &module.functions {
            self.function(function)?;
        }
        self.types(module.concrete_results.values())?;
        for req in module.callable_requirements.values().flatten() {
            self.validate_type(&req.receiver)?;
            self.trait_application(&req.interface)?;
            self.types(&req.arguments)?;
        }
        for body in module.script_bodies.values() {
            body.validate_shape(self.cancel)
                .map_err(|_| TypeTransformError::InvalidContract)?;
            let mut pending = vec![body];
            while let Some(expr) = pending.pop() {
                match expr {
                    ScriptExpr::Call {
                        callee,
                        arguments,
                        type_arguments,
                    } => {
                        self.types(type_arguments)?;
                        pending.push(callee);
                        pending.extend(arguments);
                    }
                    ScriptExpr::TraitMethod {
                        receiver,
                        interface,
                        ..
                    } => {
                        self.validate_type(receiver)?;
                        self.trait_application(interface)?;
                    }
                    ScriptExpr::Definition(_) | ScriptExpr::Name(_) => {}
                }
            }
        }
        Ok(())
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
