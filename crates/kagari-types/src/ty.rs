//! Semantic type expressions and scoped generic constraints; no execution representation.
pub mod binder;
mod bounds;
mod display;
pub mod inheritance;
pub mod matching;
mod operations;
mod order;
mod references;
pub mod refinements;
#[doc(hidden)]
pub mod shape;
pub mod substitution;
#[cfg(test)]
mod tests;
pub mod validation;

use crate::{
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{binder::BinderOwner, substitution::TypeSubstitution},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fmt::{self, Debug},
    hash::{BuildHasher, Hash, Hasher, RandomState},
    sync::{Arc, OnceLock},
};

/// Semantic target of a name in a rendered type. A native constructor
/// requires a corresponding public declaration in the requesting project.
#[derive(Debug, Clone, Copy)]
pub enum DisplayTarget<'a> {
    Definition(&'a DefinitionId),
    Parameter(&'a GenericParam),
    Native(NativeTypeConstructor),
}

/// Semantic types preserve nominal identity and container arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NominalTy {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub associated_types: BTreeMap<DefinitionId, Ty>,
}

impl NominalTy {
    /// Returns the sole positional argument of a unary application.
    pub fn single_argument(&self) -> Option<&Ty> {
        match self.arguments.as_slice() {
            [argument] => Some(argument),
            _ => None,
        }
    }

    pub fn is_unresolved(&self) -> bool {
        self.arguments
            .iter()
            .chain(self.associated_types.values())
            .any(Ty::is_unresolved)
    }

    /// A required view can leave outputs unspecified; specified outputs remain
    /// invariant and must equal the concrete implementation's checked outputs.
    pub fn satisfies(&self, required: &Self) -> bool {
        self.declaration == required.declaration
            && self.arguments == required.arguments
            && required
                .associated_types
                .iter()
                .all(|(member, ty)| self.associated_types.get(member) == Some(ty))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TyKind {
    Projection {
        arguments: Vec<Ty>,
        receiver: Box<Ty>,
        interface: Box<NominalTy>,
        member: DefinitionId,
    },
    /// Host applications are exact nominal keys. The source registrar currently
    /// supplies only zero-argument handles.
    Host(NominalTy),
    /// Receiver template in a trait signature, never an executable value layout.
    SelfType(DefinitionId),
    /// Valid only in a generic template, never in a concrete executable layout.
    Parameter(GenericParam),
    Builtin(BuiltinType),
    Tuple(Vec<Ty>),
    Function {
        params: Vec<Ty>,
        result: Box<Ty>,
    },

    Range(Box<Ty>, RangeKind),
    Array(Box<Ty>),

    Struct(NominalTy),
    /// A nominal immutable product with no object identity.
    ValueStruct(NominalTy),
    /// A nominal script-heap object backed by a registered traced Rust payload.
    NativeObject(NominalTy),
    Enum(NominalTy),
    Trait(NominalTy),
    /// A constraint variable scoped to one HIR inference session.
    Infer(u32),
    /// An unresolved type requiring inference or a diagnostic.
    Unknown,
    /// A diagnosed failure retained during source recovery.
    Error,
}

/// Summary of source recovery and template nodes anywhere in a type tree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct TypeFlags(u16);

impl TypeFlags {
    pub const HAS_INFER: Self = Self(1 << 0);
    pub const HAS_UNKNOWN: Self = Self(1 << 1);
    pub const HAS_ERROR: Self = Self(1 << 2);
    pub const HAS_PARAM: Self = Self(1 << 3);
    pub const HAS_SELF: Self = Self(1 << 4);
    pub const HAS_PROJECTION: Self = Self(1 << 5);
    const HAS_INTERFACE: Self = Self(1 << 6);
    const UNRESOLVED: Self = Self(Self::HAS_INFER.0 | Self::HAS_UNKNOWN.0 | Self::HAS_ERROR.0);
    const OPEN: Self =
        Self(Self::UNRESOLVED.0 | Self::HAS_PARAM.0 | Self::HAS_SELF.0 | Self::HAS_PROJECTION.0);

    pub fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }

    fn intersects(self, flags: Self) -> bool {
        self.0 & flags.0 != 0
    }

    fn include(&mut self, flags: Self) {
        self.0 |= flags.0;
    }
}

/// Shared immutable semantic type. Equality and order are structural, not allocation identity.
#[derive(Clone)]
pub struct Ty(Arc<TyData>);

struct TyData {
    hash: u64,
    flags: TypeFlags,
    kind: TyKind,
}

const _: () = {
    use std::mem::size_of;
    assert!(size_of::<Ty>() == size_of::<usize>());
    assert!(size_of::<Option<Ty>>() == size_of::<usize>());
};

impl Ty {
    /// Construct a type, reusing the common leaf allocations.
    pub fn new(kind: TyKind) -> Self {
        match kind {
            TyKind::Builtin(builtin) => Self::builtin(builtin),
            TyKind::Unknown => Self::unknown(),
            TyKind::Error => Self::error(),
            TyKind::Tuple(ref items) if items.is_empty() => {
                static EMPTY: OnceLock<Ty> = OnceLock::new();
                EMPTY
                    .get_or_init(|| Self::allocate(TyKind::Tuple(Vec::new())))
                    .clone()
            }
            _ => Self::allocate(kind),
        }
    }

    fn allocate(kind: TyKind) -> Self {
        static HASHER: OnceLock<RandomState> = OnceLock::new();
        let hash = HASHER.get_or_init(RandomState::new).hash_one(&kind);
        let flags = kind.flags();
        Self(Arc::new(TyData { hash, flags, kind }))
    }

    pub fn kind(&self) -> &TyKind {
        &self.0.kind
    }

    /// Take the outer kind; shared payloads are copied without rebuilding child types.
    pub fn into_kind(self) -> TyKind {
        Arc::try_unwrap(self.0).map_or_else(|shared| shared.kind.clone(), |data| data.kind)
    }

    /// Conservative shallow storage per occurrence, excluding child allocations.
    /// A budget may charge shared nodes more than once.
    pub const SHALLOW_STORAGE_BYTES: usize =
        size_of::<Self>() + size_of::<TyData>() + 2 * size_of::<usize>();

    pub fn flags(&self) -> TypeFlags {
        self.0.flags
    }

    pub fn builtin(ty: BuiltinType) -> Self {
        static BUILTINS: [OnceLock<Ty>; BuiltinType::Char as usize + 1] =
            [const { OnceLock::new() }; BuiltinType::Char as usize + 1];
        BUILTINS[ty as usize]
            .get_or_init(|| Self::allocate(TyKind::Builtin(ty)))
            .clone()
    }

    pub fn unknown() -> Self {
        static UNKNOWN: OnceLock<Ty> = OnceLock::new();
        UNKNOWN
            .get_or_init(|| Self::allocate(TyKind::Unknown))
            .clone()
    }

    pub fn error() -> Self {
        static ERROR: OnceLock<Ty> = OnceLock::new();
        ERROR.get_or_init(|| Self::allocate(TyKind::Error)).clone()
    }

    pub fn tuple(items: Vec<Ty>) -> Self {
        Self::new(TyKind::Tuple(items))
    }

    pub fn array(item: Box<Ty>) -> Self {
        Self::allocate(TyKind::Array(item))
    }

    pub fn range(item: Box<Ty>, kind: RangeKind) -> Self {
        Self::allocate(TyKind::Range(item, kind))
    }

    pub fn structure(ty: NominalTy) -> Self {
        Self::allocate(TyKind::Struct(ty))
    }

    pub fn value_struct(ty: NominalTy) -> Self {
        Self::allocate(TyKind::ValueStruct(ty))
    }

    /// Apply the category from the declaring Script header or signature.
    pub fn script_struct(ty: NominalTy, is_value: bool) -> Self {
        if is_value {
            Self::value_struct(ty)
        } else {
            Self::structure(ty)
        }
    }

    pub fn enumeration(ty: NominalTy) -> Self {
        Self::allocate(TyKind::Enum(ty))
    }

    pub fn interface(ty: NominalTy) -> Self {
        Self::allocate(TyKind::Trait(ty))
    }

    pub fn native_object(ty: NominalTy) -> Self {
        Self::allocate(TyKind::NativeObject(ty))
    }

    pub fn host(id: DefinitionId) -> Self {
        Self::allocate(TyKind::Host(NominalTy {
            declaration: id,
            arguments: Vec::new(),
            associated_types: BTreeMap::new(),
        }))
    }

    pub fn self_type(owner: DefinitionId) -> Self {
        Self::allocate(TyKind::SelfType(owner))
    }

    pub fn parameter(parameter: GenericParam) -> Self {
        Self::allocate(TyKind::Parameter(parameter))
    }

    pub fn infer(id: u32) -> Self {
        Self::allocate(TyKind::Infer(id))
    }

    /// Returns the outer nominal declaration and its expected definition kind.
    /// Parameters, projections and structural types have no nominal head.
    pub fn nominal_identity(&self) -> Option<(&DefinitionId, DefinitionKind)> {
        Some(match self.kind() {
            TyKind::Struct(nominal) | TyKind::ValueStruct(nominal) => {
                (&nominal.declaration, DefinitionKind::Struct)
            }
            TyKind::Enum(nominal) => (&nominal.declaration, DefinitionKind::Enum),
            TyKind::Trait(nominal) => (&nominal.declaration, DefinitionKind::Trait),
            TyKind::Host(ty) => (&ty.declaration, DefinitionKind::HostType),
            TyKind::NativeObject(nominal) => (&nominal.declaration, DefinitionKind::NativeType),
            _ => return None,
        })
    }

    pub fn has_infer(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_INFER)
    }

    pub fn has_unknown(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_UNKNOWN)
    }

    pub fn has_error(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_ERROR)
    }

    pub fn contains_projection(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_PROJECTION)
    }

    pub fn contains_parameter(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_PARAM)
    }

    pub fn contains_self_type(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_SELF)
    }

    pub fn contains_interface(&self) -> bool {
        self.flags().contains(TypeFlags::HAS_INTERFACE)
    }

    /// Source inference or recovery nodes cannot enter executable contracts.
    pub fn is_unresolved(&self) -> bool {
        self.flags().intersects(TypeFlags::UNRESOLVED)
    }

    pub fn is_concrete(&self) -> bool {
        !self.flags().intersects(TypeFlags::OPEN)
    }
}

impl TyKind {
    fn flags(&self) -> TypeFlags {
        fn combine(flags: &mut TypeFlags, children: &[Ty]) {
            for child in children {
                flags.include(child.flags());
            }
        }

        fn nominal(flags: &mut TypeFlags, ty: &NominalTy) {
            combine(flags, &ty.arguments);
            for child in ty.associated_types.values() {
                flags.include(child.flags());
            }
        }

        let mut flags = TypeFlags::default();
        match self {
            Self::Infer(_) => flags = TypeFlags::HAS_INFER,
            Self::Unknown => flags = TypeFlags::HAS_UNKNOWN,
            Self::Error => flags = TypeFlags::HAS_ERROR,
            Self::Parameter(_) => flags = TypeFlags::HAS_PARAM,
            Self::SelfType(_) => flags = TypeFlags::HAS_SELF,
            Self::Builtin(_) => {}
            Self::Tuple(items) => combine(&mut flags, items),
            Self::Range(item, _) | Self::Array(item) => flags = item.flags(),
            Self::Function { params, result } => {
                flags = result.flags();
                combine(&mut flags, params);
            }
            Self::Host(ty)
            | Self::Struct(ty)
            | Self::ValueStruct(ty)
            | Self::NativeObject(ty)
            | Self::Enum(ty) => nominal(&mut flags, ty),
            Self::Trait(ty) => {
                flags = TypeFlags::HAS_INTERFACE;
                nominal(&mut flags, ty);
            }
            Self::Projection {
                arguments,
                receiver,
                interface,
                ..
            } => {
                flags = TypeFlags::HAS_PROJECTION;
                flags.include(receiver.flags());
                nominal(&mut flags, interface);
                combine(&mut flags, arguments);
            }
        }
        flags
    }
}

impl Debug for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind().fmt(f)
    }
}

impl PartialEq for Ty {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.0.hash == other.0.hash && self.kind() == other.kind())
    }
}

impl Eq for Ty {}

impl Hash for Ty {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.0.hash);
    }
}

impl PartialOrd for Ty {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ty {
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            Ordering::Equal
        } else {
            self.kind().cmp(other.kind())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GenericParam {
    pub owner: BinderOwner,
    pub position: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GenericBound {
    pub ty: Ty,
    pub constraints: Vec<NominalTy>,
}

impl Ty {
    pub fn instantiate(&self, owner: &DefinitionId, arguments: &[Ty]) -> Option<Self> {
        let result = TypeSubstitution::for_owner(owner, arguments)
            .apply(self, &CancellationToken::default())
            .ok()?;
        result.is_concrete().then_some(result)
    }
}
