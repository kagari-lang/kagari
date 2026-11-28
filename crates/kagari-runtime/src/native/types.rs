//! Typed registration inputs retain scoped IDs and an immutable root-level owner.
use crate::{
    error::RuntimeError,
    native::binding::{Codec, NativeResult},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        map::DefinitionContext,
        mapping::DefinitionMapper,
        metadata::DefinitionMetadata,
        scoped::RemapDefinitions,
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_types::{
    declaration::{
        TraitDef, TypeDef, TypeDefKind, module::ModuleDecl, native::NativeTypeConstructor,
    },
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

pub(super) fn constructor_type(
    constructor: NativeTypeConstructor,
    mut arguments: Vec<Ty>,
) -> NativeResult<Ty> {
    if arguments.len() != constructor.arity() {
        return Err(conflict("constructor reference argument count"));
    }
    Ok(match constructor {
        NativeTypeConstructor::String => Ty::Builtin(BuiltinType::String),
        NativeTypeConstructor::Range(RangeKind::Full) => {
            Ty::Range(Box::new(Ty::Builtin(BuiltinType::Unit)), RangeKind::Full)
        }
        NativeTypeConstructor::Range(kind) => Ty::Range(Box::new(arguments.remove(0)), kind),
    })
}

/// A semantic type input. Only this outer handle retains a table; nested nodes use IDs.
/// Identity-free scalar/composite values need no identity table allocation.
#[derive(Debug, Clone)]
pub struct Type {
    ty: Ty,
    definitions: Option<DefinitionTable>,
}

impl Type {
    /// Retain a checked identity scope, without granting semantic verification.
    pub(crate) fn from_semantic(ty: Ty, definitions: &DefinitionTable) -> NativeResult<Self> {
        DefinitionMetadata::checked(
            definitions.clone(),
            ty.clone(),
            &CancellationToken::default(),
        )
        .map_err(conflict)?;
        Ok(Self {
            ty,
            definitions: Some(definitions.clone()),
        })
    }

    pub fn scalar(kind: BuiltinType) -> Self {
        Self {
            ty: Ty::Builtin(kind),
            definitions: None,
        }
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

    /// A builtin fixed-length array; element identity and scope are retained.
    pub fn array(element: Type) -> NativeResult<Self> {
        Self::assemble(vec![element], |mut types| {
            Ok(Ty::Array(Box::new(types.pop().expect("array element"))))
        })
    }

    pub fn tuple(items: impl IntoIterator<Item = Type>) -> NativeResult<Self> {
        Self::assemble(items.into_iter().collect(), |types| Ok(Ty::Tuple(types)))
    }

    pub fn function(params: impl IntoIterator<Item = Type>, result: Type) -> NativeResult<Self> {
        let mut types = params.into_iter().collect::<Vec<_>>();
        types.push(result);
        Self::assemble(types, |mut types| {
            let result = Box::new(types.pop().expect("function result"));
            Ok(Ty::Function {
                params: types,
                result,
            })
        })
    }

    pub fn abi(&self) -> &Ty {
        &self.ty
    }

    /// None denotes an identity-free type, not an alternate identity representation.
    pub fn definitions(&self) -> Option<&DefinitionTable> {
        self.definitions.as_ref()
    }

    /// Import this type for a structured signature, retaining the writer's identity
    /// prefix even when the original declaration was built in another scope.
    pub fn in_context(&self, context: &DefinitionContext) -> NativeResult<DefinitionMetadata<Ty>> {
        let ty = self.adopt(context)?;
        DefinitionMetadata::checked(context.snapshot(), ty, &CancellationToken::default())
            .map_err(conflict)
    }

    pub(crate) fn adopt(&self, context: &DefinitionContext) -> NativeResult<Ty> {
        match &self.definitions {
            None => Ok(self.ty.clone()),
            Some(definitions) if definitions.id() == context.snapshot().id() => Ok(self.ty.clone()),
            Some(definitions) => DefinitionMetadata::checked(
                definitions.clone(),
                self.ty.clone(),
                &CancellationToken::default(),
            )
            .and_then(|input| input.import_into(context, &CancellationToken::default()))
            .map(|input| input.into_records())
            .map_err(conflict),
        }
    }

    pub(crate) fn same_type(&self, other: &Self) -> bool {
        Self::compose(vec![self.clone(), other.clone()])
            .is_ok_and(|(_, types)| types[0] == types[1])
    }

    fn compose(inputs: Vec<Self>) -> NativeResult<(Option<DefinitionTable>, Vec<Ty>)> {
        let mut definitions: Option<DefinitionTable> = None;
        let mut foreign = false;
        for input in &inputs {
            if let Some(scope) = &input.definitions {
                match &definitions {
                    None => definitions = Some(scope.clone()),
                    Some(current) if current.id() != scope.id() => foreign = true,
                    Some(current) if current.len() < scope.len() => {
                        definitions = Some(scope.clone())
                    }
                    _ => {}
                }
            }
        }
        if foreign {
            let context = DefinitionContext::new().map_err(conflict)?;
            let types = inputs
                .iter()
                .map(|input| input.adopt(&context))
                .collect::<NativeResult<_>>()?;
            Ok((Some(context.snapshot()), types))
        } else {
            Ok((
                definitions,
                inputs.into_iter().map(|input| input.ty).collect(),
            ))
        }
    }

    fn assemble(
        inputs: Vec<Self>,
        build: impl FnOnce(Vec<Ty>) -> NativeResult<Ty>,
    ) -> NativeResult<Self> {
        let (definitions, types) = Self::compose(inputs)?;
        Ok(Self {
            ty: build(types)?,
            definitions,
        })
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
    pub(crate) definitions: DefinitionTable,
    pub(crate) declaration: Arc<TypeDef>,
    pub(crate) parameter_names: Vec<String>,
}

impl TypeRef {
    /// Obtain a reference from its defining module without constructing a runtime.
    /// A later assembly checks applications against the definitions actually selected.
    pub fn from_module(owner: &DefinitionMetadata<ModuleDecl>, name: &str) -> NativeResult<Self> {
        let mut matches = owner.records().types.iter().filter(|ty| ty.name == name);
        let ty = matches
            .next()
            .ok_or_else(|| conflict(format!("{}: no type {name}", owner.records().identity)))?;
        if matches.next().is_some() || owner.records().traits.iter().any(|t| t.name == name) {
            return Err(conflict(format!(
                "{}: ambiguous type {name}",
                owner.records().identity
            )));
        }
        let id = owner
            .records()
            .definition(ty.kind.definition_kind(), name, owner.definitions())
            .map_err(conflict)?;
        Ok(Self::from_record(id, owner.definitions().clone(), ty))
    }

    pub(crate) fn from_record(
        id: DefinitionId,
        definitions: DefinitionTable,
        ty: &TypeDef,
    ) -> Self {
        Self {
            id,
            definitions,
            parameter_names: (0..ty.generic_params.len())
                .map(|i| format!("T{i}"))
                .collect(),
            declaration: Arc::new(ty.clone()),
        }
    }

    pub(crate) fn adopt(&self, context: &DefinitionContext) -> NativeResult<Self> {
        let (id, declaration, _) = adopt_reference(
            self.id,
            &self.definitions,
            self.declaration.as_ref(),
            context,
        )?;
        for variant in &declaration.variants {
            context
                .intern_child(id, DefinitionKind::Variant, &variant.name, 0)
                .map_err(conflict)?;
        }
        Ok(Self {
            id,
            definitions: context.snapshot(),
            declaration: Arc::new(declaration),
            parameter_names: self.parameter_names.clone(),
        })
    }

    pub fn id(&self) -> DefinitionId {
        self.id
    }

    pub fn definitions(&self) -> &DefinitionTable {
        &self.definitions
    }

    pub fn codec(&self) -> Codec {
        match self.declaration.kind {
            TypeDefKind::Enum | TypeDefKind::Host(_) | TypeDefKind::Native(_) => Codec::Value,
            _ => Codec::Object {
                declaration: self.id,
                definitions: self.definitions.clone(),
            },
        }
    }

    pub fn apply(&self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<Type> {
        let arguments = arguments.into_iter().collect::<Vec<_>>();
        if arguments.len() != self.declaration.generic_params.len() {
            return Err(conflict("native type argument count"));
        }
        if let TypeDefKind::Native(constructor) = self.declaration.kind {
            return Type::assemble(arguments, |arguments| {
                constructor_type(constructor, arguments)
            });
        }
        let nominal = NominalTy {
            declaration: self.id,
            arguments: vec![],
            associated_types: BTreeMap::new(),
        };
        let root = match self.declaration.kind {
            TypeDefKind::Struct => Ty::Struct(nominal),
            TypeDefKind::Enum => Ty::Enum(nominal),
            TypeDefKind::NativeStorage(_) => Ty::NativeObject(nominal),
            TypeDefKind::Host(_) if arguments.is_empty() => Ty::Host(self.id),
            TypeDefKind::Host(_) => return Err(conflict("external identities cannot be generic")),
            _ => return Err(conflict("unsupported authoring type kind")),
        };
        let mut inputs = vec![Type::from_semantic(root, &self.definitions)?];
        inputs.extend(arguments);
        Type::assemble(inputs, |mut inputs| {
            let mut result = inputs.remove(0);
            match &mut result {
                Ty::Struct(nominal) | Ty::Enum(nominal) | Ty::NativeObject(nominal) => {
                    nominal.arguments = inputs
                }
                Ty::Host(_) if inputs.is_empty() => {}
                _ => unreachable!("nominal input"),
            }
            Ok(result)
        })
    }

    /// Member lookup preserves the enum declaration's retained identity scope.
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
            id: ModuleDecl::variant_id(self.id, name, &self.definitions).map_err(conflict)?,
            definitions: self.definitions.clone(),
        })
    }
}

/// Execution still validates the selected generation, owner and payload layout.
#[derive(Debug, Clone)]
pub struct VariantRef {
    pub(crate) id: DefinitionId,
    pub(crate) definitions: DefinitionTable,
}

impl VariantRef {
    pub fn id(&self) -> DefinitionId {
        self.id
    }

    pub fn definitions(&self) -> &DefinitionTable {
        &self.definitions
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
    pub(crate) definitions: DefinitionTable,
    pub(crate) contract: Arc<TraitDef>,
}

impl TraitRef {
    pub(crate) fn adopt(&self, context: &DefinitionContext) -> NativeResult<Self> {
        let (id, contract, _) =
            adopt_reference(self.id, &self.definitions, self.contract.as_ref(), context)?;
        for method in &contract.methods {
            context
                .intern_child(id, DefinitionKind::Method, &method.name, 0)
                .map_err(conflict)?;
        }
        Ok(Self {
            id,
            definitions: context.snapshot(),
            contract: Arc::new(contract),
        })
    }

    pub fn apply(&self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<AppliedTrait> {
        let mut inputs = vec![Type::from_semantic(
            Ty::Trait(NominalTy {
                declaration: self.id,
                arguments: vec![],
                associated_types: BTreeMap::new(),
            }),
            &self.definitions,
        )?];
        inputs.extend(arguments);
        let applied = Type::assemble(inputs, |mut inputs| {
            let Ty::Trait(mut nominal) = inputs.remove(0) else {
                unreachable!("trait input")
            };
            nominal.arguments = inputs;
            Ok(Ty::Trait(nominal))
        })?;
        let Ty::Trait(ty) = applied.ty else {
            unreachable!("trait input")
        };
        Ok(AppliedTrait {
            contract: self.clone(),
            ty,
            definitions: applied.definitions.expect("nominal scope"),
        })
    }

    pub fn method(&self, name: &str) -> NativeResult<MethodRef> {
        if !self
            .contract
            .methods
            .iter()
            .any(|method| method.name == name)
        {
            return Err(conflict("unknown Kagari trait method"));
        }
        Ok(MethodRef {
            owner: self.clone(),
            id: ModuleDecl::method_id(self.id, name, &self.definitions).map_err(conflict)?,
        })
    }

    pub fn receiver(&self) -> Type {
        Type {
            ty: Ty::SelfType(self.id),
            definitions: Some(self.definitions.clone()),
        }
    }

    pub fn id(&self) -> DefinitionId {
        self.id
    }

    pub fn definitions(&self) -> &DefinitionTable {
        &self.definitions
    }
}

#[derive(Debug, Clone)]
pub struct AppliedTrait {
    pub(crate) contract: TraitRef,
    pub(crate) ty: NominalTy,
    pub(crate) definitions: DefinitionTable,
}

impl AppliedTrait {
    pub fn associated(mut self, name: &str, ty: Type) -> NativeResult<Self> {
        let id = self
            .contract
            .definitions
            .lookup_child(self.contract.id, DefinitionKind::AssociatedType, name, 0)
            .ok_or_else(|| conflict("unknown associated type"))?;
        if !self
            .contract
            .contract
            .associated_types
            .iter()
            .any(|member| member.declaration == id)
        {
            return Err(conflict("unknown associated type"));
        }
        let member = Type::from_semantic(Ty::SelfType(id), &self.contract.definitions)?;
        let applied = Type::assemble(vec![self.ty(), ty, member], |mut inputs| {
            let Ty::SelfType(id) = inputs.pop().expect("member") else {
                unreachable!("member input")
            };
            let value = inputs.pop().expect("associated output");
            let Ty::Trait(mut nominal) = inputs.pop().expect("trait") else {
                unreachable!("trait input")
            };
            if nominal.associated_types.insert(id, value).is_some() {
                return Err(conflict("duplicate associated type"));
            }
            Ok(Ty::Trait(nominal))
        })?;
        let Ty::Trait(ty) = applied.ty else {
            unreachable!("trait input")
        };
        self.ty = ty;
        self.definitions = applied.definitions.expect("nominal scope");
        Ok(self)
    }

    pub fn ty(&self) -> Type {
        Type {
            ty: Ty::Trait(self.ty.clone()),
            definitions: Some(self.definitions.clone()),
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
        self.id
    }

    pub fn definitions(&self) -> &DefinitionTable {
        &self.owner.definitions
    }
}

#[derive(Debug, Clone)]
pub struct FunctionRef {
    pub(crate) id: DefinitionId,
    pub(crate) definitions: DefinitionTable,
}

impl FunctionRef {
    pub fn id(&self) -> DefinitionId {
        self.id
    }

    pub fn definitions(&self) -> &DefinitionTable {
        &self.definitions
    }
}

pub(crate) fn same_definition(
    left: DefinitionId,
    left_scope: &DefinitionTable,
    right: DefinitionId,
    right_scope: &DefinitionTable,
) -> bool {
    match (left_scope.resolve(left), right_scope.resolve(right)) {
        (Ok(left), Ok(right)) => {
            left.module() == right.module() && left.segments().eq(right.segments())
        }
        _ => false,
    }
}

fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}

fn adopt_reference<T: RemapDefinitions>(
    id: DefinitionId,
    definitions: &DefinitionTable,
    record: &T,
    context: &DefinitionContext,
) -> NativeResult<(DefinitionId, T, DefinitionTable)> {
    let cancel = CancellationToken::default();
    let mut ids = HashSet::from([id]);
    record
        .visit_definition_ids(
            &mut |id| {
                ids.insert(*id);
                Ok(())
            },
            &cancel,
        )
        .map_err(conflict)?;
    let remap = context.import(definitions, ids).map_err(conflict)?;
    let record = record
        .remap_definitions(&mut DefinitionMapper::new(
            &mut |id| remap.map(*id).map_err(Into::into),
            &context.snapshot(),
            &cancel,
        ))
        .map_err(conflict)?;
    Ok((remap.map(id).map_err(conflict)?, record, context.snapshot()))
}
