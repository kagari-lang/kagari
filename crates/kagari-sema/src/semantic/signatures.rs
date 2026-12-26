//! Callable and static contracts tied to one lowered module and semantic environment.

use crate::types::NamedGenericParam;
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{BodyOwner, FunctionId, HirOwner, ParamId, StaticId},
        writeability::Writeability,
    },
};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use smallvec::SmallVec;

/// Checked function records with eight inline slots before heap allocation.
pub(crate) type TypedFunctionBuffer = SmallVec<[TypedFunction; 8]>;

/// Checked parameters with four inline slots before heap allocation.
pub(crate) type TypedParameterBuffer = SmallVec<[TypedParameter; 4]>;

/// A declared callable's semantic signature, separate from its lowered body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFunction {
    /// The implementation belongs to the declaration, independently of call syntax.
    pub implementation: FunctionImplementation,
    /// Generic binders, including inherited implementation binders where applicable.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked constraints keyed by the declaring parameter, including inherited
    /// impl parameters shadowed by a method parameter with the same name.
    pub bounds: HashMap<Ty, Vec<NominalTy>>,
    /// Local function slot in the matching lowered module.
    pub id: FunctionId,
    /// Diagnostic name of the function/method.
    pub name: String,
    /// Named typed parameters in call order.
    pub params: TypedParameterBuffer,
    /// Declared/inferred result; recovery can retain an error type.
    pub return_type: Ty,
}

impl TypedFunction {
    /// Unapplied function type, with the declaration's original binders.
    pub fn function_type(&self) -> Ty {
        Ty::new(TyKind::Function {
            params: self.params.iter().map(|p| p.ty.clone()).collect(),
            result: Box::new(self.return_type.clone()),
        })
    }

    pub(crate) fn has_unresolved_types(&self) -> bool {
        self.return_type.is_unresolved()
            || self.params.iter().any(|param| param.ty.is_unresolved())
            || self.bounds.iter().any(|(subject, constraints)| {
                subject.is_unresolved() || constraints.iter().any(NominalTy::is_unresolved)
            })
    }
}

/// Implementation provenance carried with checked callable signatures.
/// The enclosing module/function identity selects a script body; required trait
/// methods await an implementation. Native bindings are installed input and do
/// not acquire authority from the declaration's name or source URI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionImplementation {
    /// A source body selected through the enclosing function/module identity.
    Script,
    /// An authored native declaration, without executable evidence.
    Native,
    /// A trait requirement awaiting an implementation, with no script body.
    Required,
}

/// A function parameter binding paired with its semantic type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedParameter {
    /// Source parameter identity belonging to the same lowering.
    pub id: ParamId,
    /// Normalized binding policy; source parameters are always `Val`.
    pub writeability: Writeability,
    /// Diagnostic parameter name.
    pub name: String,
    /// Resolved semantic type, possibly recovered after an error.
    pub ty: Ty,
}

/// Immutable callable and static contracts normalized in one visible environment.
///
/// The signature stage resolves written types; body preparation then normalizes
/// those types against the complete aggregate catalog. Constants, selected bodies
/// and the full module result share this same owner through `Arc`. The local
/// function index contains positions, never another copy of each signature.
///
/// For `fn read(x: Item) -> i32 { x.value }`, the function record owns the parameter
/// and result contract. The body result owns the binding, field selection and
/// expression type of `x.value`. A body edit does not make old local IDs valid in
/// the new lowering: retain these contracts with their matching module snapshot.
/// Recovery may retain error types; this record alone does not authorize compilation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BodySignatures {
    functions: TypedFunctionBuffer,
    positions: HashMap<FunctionId, usize>,
    statics: HashMap<StaticId, Ty>,
    has_unresolved_types: bool,
}

impl BodySignatures {
    pub(crate) fn new(functions: TypedFunctionBuffer, statics: HashMap<StaticId, Ty>) -> Self {
        let mut has_unresolved_types = statics.values().any(Ty::is_unresolved);
        let positions = functions
            .iter()
            .enumerate()
            .map(|(index, function)| {
                has_unresolved_types = has_unresolved_types || function.has_unresolved_types();
                (function.id, index)
            })
            .collect();
        Self {
            functions,
            positions,
            statics,
            has_unresolved_types,
        }
    }

    pub(crate) fn has_unresolved_types(&self) -> bool {
        self.has_unresolved_types
    }

    /// Borrows callable contracts in prepared declaration order.
    pub fn functions(&self) -> &[TypedFunction] {
        &self.functions
    }

    /// Finds a local function in the matching module's declaration table.
    ///
    /// Returns `None` when this module has no such slot. `FunctionId` is module-local;
    /// callers must retain the owning module rather than mixing numeric slots.
    pub fn function(&self, id: FunctionId) -> Option<&TypedFunction> {
        self.positions.get(&id).map(|index| &self.functions[*index])
    }

    /// Borrows a parameter only when its complete arena/owner/slot ID matches.
    pub fn parameter(&self, id: ParamId) -> Option<&TypedParameter> {
        let HirOwner::Body(BodyOwner::Function(owner)) = id.owner() else {
            return None;
        };
        self.function(owner)?
            .params
            .get(id.index())
            .filter(|parameter| parameter.id == id)
    }

    /// Borrows the normalized type of a runtime static in this module.
    pub fn static_type(&self, id: StaticId) -> Option<&Ty> {
        self.statics.get(&id)
    }

    /// Borrows all normalized runtime static types, keyed by local declaration ID.
    pub fn statics(&self) -> &HashMap<StaticId, Ty> {
        &self.statics
    }
}
