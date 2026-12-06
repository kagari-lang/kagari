//! Typed registration inputs use exact declaration names without granting authority.
use crate::{
    error::RuntimeError,
    native::binding::{Codec, NativeResult},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::{TraitDef, TypeDef, TypeDefKind, module::ModuleDecl};
use kagari_types::{
    declaration::{TraitDef as TraitHeader, TypeDef as TypeHeader, TypeKind},
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn constructor_type(
    constructor: NativeTypeConstructor,
    mut arguments: Vec<Ty>,
) -> NativeResult<Ty> {
    if arguments.len() != constructor.arity() {
        return Err(conflict("constructor reference argument count"));
    }
    Ok(match constructor {
        NativeTypeConstructor::String => Ty::builtin(BuiltinType::String),
        NativeTypeConstructor::Range(RangeKind::Full) => {
            Ty::range(Box::new(Ty::builtin(BuiltinType::Unit)), RangeKind::Full)
        }
        NativeTypeConstructor::Range(kind) => Ty::range(Box::new(arguments.remove(0)), kind),
    })
}

/// A semantic type input. An exact name does not establish declaration membership.
#[derive(Debug, Clone)]
pub struct Type {
    ty: Ty,
}

impl Type {
    pub(crate) fn from_semantic(ty: Ty) -> Self {
        Self { ty }
    }

    pub fn scalar(kind: BuiltinType) -> Self {
        Self::from_semantic(Ty::builtin(kind))
    }

    pub fn unit() -> Self {
        Self::scalar(BuiltinType::Unit)
    }

    pub fn bool() -> Self {
        Self::scalar(BuiltinType::Bool)
    }

    pub fn char() -> Self {
        Self::scalar(BuiltinType::Char)
    }

    pub fn i32() -> Self {
        Self::scalar(BuiltinType::I32)
    }

    pub fn i64() -> Self {
        Self::scalar(BuiltinType::I64)
    }

    pub fn u32() -> Self {
        Self::scalar(BuiltinType::U32)
    }

    pub fn u64() -> Self {
        Self::scalar(BuiltinType::U64)
    }

    pub fn f64() -> Self {
        Self::scalar(BuiltinType::F64)
    }

    /// A builtin fixed-length array; the element type is retained.
    pub fn array(element: Type) -> NativeResult<Self> {
        Self::assemble(vec![element], |mut types| {
            Ok(Ty::array(Box::new(types.pop().expect("array element"))))
        })
    }

    pub fn tuple(items: impl IntoIterator<Item = Type>) -> NativeResult<Self> {
        Self::assemble(items.into_iter().collect(), |types| Ok(Ty::tuple(types)))
    }

    pub fn function(params: impl IntoIterator<Item = Type>, result: Type) -> NativeResult<Self> {
        let mut types = params.into_iter().collect::<Vec<_>>();
        types.push(result);
        Self::assemble(types, |mut types| {
            let result = Box::new(types.pop().expect("function result"));
            Ok(Ty::new(TyKind::Function {
                params: types,
                result,
            }))
        })
    }

    pub fn abi(&self) -> &Ty {
        &self.ty
    }

    pub(crate) fn same_type(&self, other: &Self) -> bool {
        self.ty == other.ty
    }

    fn assemble(
        inputs: Vec<Self>,
        build: impl FnOnce(Vec<Ty>) -> NativeResult<Ty>,
    ) -> NativeResult<Self> {
        build(inputs.into_iter().map(|input| input.ty).collect()).map(Self::from_semantic)
    }
}

#[derive(Debug, Clone)]
pub struct ParameterRef {
    pub(crate) ty: Type,
}

impl ParameterRef {
    pub fn ty(&self) -> Type {
        self.ty.clone()
    }
}

#[derive(Debug, Clone)]
pub struct TypeRef {
    pub(crate) id: DefinitionId,
    pub(crate) declaration: Arc<TypeDef>,
    pub(crate) parameter_names: Vec<String>,
}

impl TypeRef {
    /// Obtain a reference from its defining module without constructing a runtime.
    /// A later assembly checks applications against the definitions actually selected.
    pub fn from_module(owner: &ModuleDecl, name: &str) -> NativeResult<Self> {
        let mut matches = owner.types.iter().filter(|ty| ty.name == name);
        let ty = matches
            .next()
            .ok_or_else(|| conflict(format!("{}: no type {name}", owner.identity)))?;
        if matches.next().is_some() || owner.traits.iter().any(|t| t.name == name) {
            return Err(conflict(format!(
                "{}: ambiguous type {name}",
                owner.identity
            )));
        }
        let id = owner
            .definition(ty.kind.definition_kind(), name)
            .map_err(conflict)?;
        Ok(Self::from_record(id, ty))
    }

    pub(crate) fn from_record(id: DefinitionId, ty: &TypeDef) -> Self {
        Self {
            id,
            parameter_names: (0..ty.generic_params.len())
                .map(|i| format!("T{i}"))
                .collect(),
            declaration: Arc::new(ty.clone()),
        }
    }

    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }

    pub fn codec(&self) -> Codec {
        match self.declaration.kind {
            TypeDefKind::Enum | TypeDefKind::Host(_) | TypeDefKind::Native(_) => Codec::Value,
            _ => Codec::Object {
                declaration: self.id.clone(),
            },
        }
    }

    pub fn apply(&self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<Type> {
        let kind = match self.declaration.kind {
            TypeDefKind::Struct => TypeKind::Struct,
            TypeDefKind::Enum => TypeKind::Enum,
            TypeDefKind::Native(constructor) => TypeKind::Native(constructor),
            TypeDefKind::NativeStorage(_) => TypeKind::NativeStorage,
            TypeDefKind::Host(_) => TypeKind::Host,
        };
        apply_nominal(
            &self.id,
            kind,
            self.declaration.generic_params.len(),
            arguments,
        )
    }

    /// Resolve a declared member of this enum.
    pub fn variant(&self, name: &str) -> NativeResult<VariantRef> {
        if self.declaration.kind != TypeDefKind::Enum
            || !self
                .declaration
                .variants
                .iter()
                .any(|variant| variant.name == name)
        {
            return Err(conflict("unknown enum variant"));
        }
        Ok(VariantRef {
            id: ModuleDecl::variant_id(&self.id, name).map_err(conflict)?,
        })
    }
}

/// A type reference for source authoring. It supplies no executable policy or storage.
#[derive(Debug, Clone)]
pub struct CheckedTypeRef {
    id: DefinitionId,
    header: Arc<TypeHeader>,
}

impl CheckedTypeRef {
    pub(crate) fn new(id: DefinitionId, header: TypeHeader) -> Self {
        Self {
            id,
            header: Arc::new(header),
        }
    }

    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }

    pub fn header(&self) -> &TypeHeader {
        &self.header
    }

    pub fn codec(&self) -> Codec {
        match self.header.kind {
            TypeKind::Enum | TypeKind::Host | TypeKind::Native(_) => Codec::Value,
            _ => Codec::Object {
                declaration: self.id.clone(),
            },
        }
    }

    pub fn apply(&self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<Type> {
        apply_nominal(
            &self.id,
            self.header.kind,
            self.header.generic_params.len(),
            arguments,
        )
    }

    pub fn variant(&self, name: &str) -> NativeResult<VariantRef> {
        if self.header.kind != TypeKind::Enum
            || !self
                .header
                .variants
                .iter()
                .any(|variant| variant.name == name)
        {
            return Err(conflict("unknown enum variant"));
        }
        Ok(VariantRef {
            id: ModuleDecl::variant_id(&self.id, name).map_err(conflict)?,
        })
    }
}

fn apply_nominal(
    id: &DefinitionId,
    kind: TypeKind,
    arity: usize,
    arguments: impl IntoIterator<Item = Type>,
) -> NativeResult<Type> {
    let arguments = arguments
        .into_iter()
        .map(|argument| argument.ty)
        .collect::<Vec<_>>();
    if arguments.len() != arity {
        return Err(conflict("native type argument count"));
    }
    if let TypeKind::Native(constructor) = kind {
        return constructor_type(constructor, arguments).map(Type::from_semantic);
    }
    if kind == TypeKind::Host {
        if !arguments.is_empty() {
            return Err(conflict("external identities cannot be generic"));
        }
        return Ok(Type::from_semantic(Ty::host(id.clone())));
    }
    let nominal = NominalTy {
        declaration: id.clone(),
        arguments,
        associated_types: BTreeMap::new(),
    };
    let ty = match kind {
        TypeKind::Struct => Ty::structure(nominal),
        TypeKind::Enum => Ty::enumeration(nominal),
        TypeKind::NativeStorage => Ty::native_object(nominal),
        _ => return Err(conflict("unsupported authoring type kind")),
    };
    Ok(Type::from_semantic(ty))
}

/// Execution still validates the selected generation, owner and payload layout.
#[derive(Debug, Clone)]
pub struct VariantRef {
    pub(crate) id: DefinitionId,
}

impl VariantRef {
    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }
}

pub enum Receiver {
    Concrete(Type),
    Declaration(TypeRef),
}

impl From<Type> for Receiver {
    fn from(ty: Type) -> Self {
        Self::Concrete(ty)
    }
}

impl From<TypeRef> for Receiver {
    fn from(ty: TypeRef) -> Self {
        Self::Declaration(ty)
    }
}

#[derive(Debug, Clone)]
pub struct TraitRef {
    pub(crate) id: DefinitionId,
    pub(crate) contract: Arc<TraitDef>,
}

impl TraitRef {
    pub fn apply(&self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<AppliedTrait> {
        Ok(AppliedTrait {
            contract: self.clone(),
            ty: NominalTy {
                declaration: self.id.clone(),
                arguments: arguments.into_iter().map(|argument| argument.ty).collect(),
                associated_types: BTreeMap::new(),
            },
        })
    }

    pub fn method(&self, name: &str) -> NativeResult<MethodRef> {
        if !self
            .contract
            .methods
            .iter()
            .any(|method| method.signature.name == name)
        {
            return Err(conflict("unknown Kagari trait method"));
        }
        Ok(MethodRef {
            owner: self.clone(),
            id: ModuleDecl::method_id(&self.id, name).map_err(conflict)?,
        })
    }

    pub fn receiver(&self) -> Type {
        Type {
            ty: Ty::self_type(self.id.clone()),
        }
    }

    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }
}

/// A trait reference for source authoring, without executable default selectors.
#[derive(Debug, Clone)]
pub struct CheckedTraitRef {
    id: DefinitionId,
    header: Arc<TraitHeader>,
}

impl CheckedTraitRef {
    pub(crate) fn new(id: DefinitionId, header: TraitHeader) -> Self {
        Self {
            id,
            header: Arc::new(header),
        }
    }

    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }

    pub fn header(&self) -> &TraitHeader {
        &self.header
    }

    pub fn method(&self, name: &str) -> NativeResult<DefinitionId> {
        if !self
            .header
            .methods
            .iter()
            .any(|method| method.signature.name == name)
        {
            return Err(conflict("unknown Kagari trait method"));
        }
        ModuleDecl::method_id(&self.id, name).map_err(conflict)
    }

    pub fn associated_type(&self, name: &str) -> NativeResult<DefinitionId> {
        let id = self
            .id
            .child(DefinitionKind::AssociatedType, name, 0)
            .map_err(conflict)?;
        if !self
            .header
            .associated_types
            .iter()
            .any(|member| member.declaration == id)
        {
            return Err(conflict("unknown associated type"));
        }
        Ok(id)
    }
}

#[derive(Debug, Clone)]
pub struct AppliedTrait {
    pub(crate) contract: TraitRef,
    pub(crate) ty: NominalTy,
}

impl AppliedTrait {
    pub fn associated(mut self, name: &str, ty: Type) -> NativeResult<Self> {
        let id = self
            .contract
            .id
            .child(DefinitionKind::AssociatedType, name, 0)
            .map_err(conflict)?;
        if !self
            .contract
            .contract
            .associated_types
            .iter()
            .any(|member| member.declaration == id)
        {
            return Err(conflict("unknown associated type"));
        }
        if self.ty.associated_types.insert(id, ty.ty).is_some() {
            return Err(conflict("duplicate associated type"));
        }
        Ok(self)
    }

    pub fn ty(&self) -> Type {
        Type {
            ty: Ty::interface(self.ty.clone()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MethodRef {
    pub(crate) owner: TraitRef,
    pub(crate) id: DefinitionId,
}

impl MethodRef {
    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }
}

#[derive(Debug, Clone)]
pub struct FunctionRef {
    pub(crate) id: DefinitionId,
}

impl FunctionRef {
    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }
}

fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
