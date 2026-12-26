//! Node-keyed types and selected semantic operations, shared by tooling and compiler lowering.

use crate::{
    callable::AppliedCallSignature,
    declarations::Declarations,
    language::semantics as traits,
    resolver::resolved::ResolvedName,
    semantic::body_slots::{BodyNode, BodySlot, Dense},
    typeck::{
        diagnostics::{AnchoredDiagnostic, BodyAnchor, anchor_body},
        scalar::ScalarValue,
        table::propagation::ResolvedPropagation,
    },
    types::{
        AssociatedTypeFamily, AssociatedTypeParameters, NamedGenericParam, TyExt, TypeSubstitution,
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{
            BodyOwner, ConstId, ExprId, FieldId, FunctionId, HirOwner, LocalId, LoweringId,
            PatternId, PlaceId, TypeRefId,
        },
        item::Module,
    },
};
use kagari_source::diagnostic::Diagnostic;
use kagari_types::ty::{NominalTy, Ty, TyKind};
use smallvec::SmallVec;
use std::sync::Arc;

/// Declaration/binder identity selected for a source type reference, separate from its resulting type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTypeTarget {
    /// Canonical source type definition.
    Source(DefinitionId),
    /// Canonical associated type/family definition.
    AssociatedType(DefinitionId),
    /// A generic binder keyed by its authored owner and ordinal.
    Generic {
        owner: DefinitionId,
        position: usize,
    },
}

/// A semantic type plus the optional declaration/binder identity selected during resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTypeRef {
    /// Resolved or recovered semantic type.
    pub ty: Ty,
    /// Semantic target used by alias, constraint and Native type checking, as well as navigation.
    /// Structural/intrinsic type forms may have no declaration target.
    pub target: Option<ResolvedTypeTarget>,
}

/// Selected callable category, distinct from the callee expression's name binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallTarget<F = FunctionId> {
    /// The recorded receiver is the callee expression. Its evaluation exits
    /// before any callable value or explicit argument can be produced.
    TerminatingCallee,
    /// A canonical semantic function definition, including cross-module calls.
    SourceFunction(DefinitionId),
    /// A function slot in the matching lowered module.
    Function(F),
    /// A callable value whose callee expression must be evaluated.
    Value,

    /// A selected trait method through an applied interface.
    TraitMethod {
        /// Canonical method definition identity.
        method: DefinitionId,
        /// Applied interface used for the method selection.
        interface: NominalTy,
    },
}

/// Type-checking result for a call/operator/protocol or named Script function value.
/// For a callable value, the expression site records specialization without a call.
///
/// ```text
/// ExprKind::Call { callee: name_id, args: [arg_id], ... }
/// ResolvedNames.expr_resolution(name_id) -> source/function binding
/// TypeTable.call_resolution(call_id) -> ResolvedCall
/// +-- target: selected callable identity/category
/// +-- receiver: optional expression evaluated once before explicit arguments
/// +-- type_arguments: substituted types in declaration order
/// `-- signature: applied parameter/result contract, when available
/// ```
///
/// A method receiver and a callable-value callee are represented explicitly for
/// evaluation order. The applied parameter types need not equal argument expression
/// types after coercions. This record is semantic input to compiler lowering, not
/// a runtime function pointer or executed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCall<R = ExprId, F = FunctionId> {
    /// Selected callable category and canonical/local identity.
    pub target: CallTarget<F>,
    /// Evaluated before explicit arguments, exactly once.
    pub receiver: Option<R>,
    /// Declaration parameter order; arguments may refer to an enclosing binder.
    pub type_arguments: Vec<Ty>,
    /// Can be absent for incomplete calls, terminating callees or language helpers.
    /// For a named call like `consume(stop())` where `stop()` never returns,
    /// the selection survives but only the inner call has an applied signature.
    pub signature: Option<AppliedCallSignature>,
}

/// Selected nominal constructor and field identities aligned to source initializer order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStructInit {
    /// Canonical struct definition identity.
    pub structure: DefinitionId,
    /// Explicit source order, including holes for unknown initializer fields.
    pub fields: Vec<Option<DefinitionId>>,
    /// Omitted accessible fields supplied by the update base, in declaration order.
    /// Empty without a base or when every field is explicitly initialized. The
    /// operand itself belongs only to ExprKind::StructInit and must still run.
    pub base_fields: Vec<DefinitionId>,
}

/// Known enum owner and optional selected variant for construction/recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEnumConstructor {
    /// For braced construction, payload slot of each initializer in written order.
    pub field_slots: Option<Vec<usize>>,
    /// Canonical enum definition identity.
    pub enumeration: DefinitionId,
    /// Missing members keep their known enum owner for error recovery.
    pub variant: Option<DefinitionId>,
}

// A failed named field list still has a selected variant. Keep its context
// instead of slots, since the expression itself has the error type.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EnumConstructor {
    Resolved(ResolvedEnumConstructor),
    IncompleteFields {
        variant: DefinitionId,
        application: Option<Ty>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TraitImplementation {
    declaration: DefinitionId,
    parameters: Vec<NamedGenericParam>,
    bounds: super::GenericBounds,
    methods: HashMap<DefinitionId, FunctionId>,
}

/// Static protocol selections shared by all operations in a collection literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCollection {
    /// Result of construction, even if a later operand makes the expression diverge.
    pub receiver: Ty,
    /// Applied CollectionLiteral or FromRepeat contract.
    pub constructor: NominalTy,
    /// Applied FromElements or FromEntries contract for nonempty lists.
    pub insertion: Option<NominalTy>,
}

/// Applied Iterable/Iterator contracts selected for a `for` iterable expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIteration {
    /// Interface used to obtain the iterator.
    pub into_interface: NominalTy,
    /// Semantic iterator value type.
    pub iterator: Ty,
    /// Interface used to obtain each next element.
    pub next_interface: NominalTy,
    /// Semantic element type bound by the loop pattern.
    pub item: Ty,
}

/// Snapshot-facing projection of signature and checked body facts.
///
/// Body keys are relative slots internally and qualified by the active lowering on read.
/// Absence is distinct from a recorded recovery type such as `Ty::error()`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TypeTable {
    signature: Arc<SignatureFacts>,
    bodies: BodyResults,
}

/// Declaration-only facts. Slots and navigation targets belong to the matching lowering.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignatureFacts {
    implementations: HashMap<(NominalTy, Ty), TraitImplementation>,
    field_types: HashMap<FieldId, Ty>,
    pub(crate) associated_bounds: HashMap<DefinitionId, Vec<NominalTy>>,
    pub(crate) associated_type_parameters: HashMap<DefinitionId, AssociatedTypeParameters>,
    pub(crate) associated_type_families: HashMap<DefinitionId, AssociatedTypeFamily>,
    arena: Option<LoweringId>,
    constraints: HashMap<BodySlot<TypeRefId>, Option<NominalTy>>,
    type_refs: Dense<ResolvedTypeRef>,
    const_types: Dense<Ty>,
    function_defs: HashMap<FunctionId, DefinitionId>,
    function_slots: HashMap<DefinitionId, FunctionId>,
}

/// Independently stored facts for one checked body. Each slot is relative to that body.
/// Distinct operations may coexist at the same slot (e.g. a protocol call and receiver).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BodyCheckResult {
    diagnostics: SmallVec<[AnchoredDiagnostic<BodyAnchor>; 4]>,
    valid: bool,
    collections: HashMap<BodySlot<ExprId>, ResolvedCollection>,
    iterations: HashMap<BodySlot<ExprId>, ResolvedIteration>,
    propagations: HashMap<BodySlot<ExprId>, ResolvedPropagation<StoredCall>>,
    protocol_receivers: HashMap<BodySlot<ExprId>, Ty>,
    associated_consts: HashMap<BodySlot<ExprId>, ResolvedAssociatedConst>,
    expr_fields: HashMap<BodySlot<ExprId>, DefinitionId>,
    place_fields: HashMap<BodySlot<PlaceId>, DefinitionId>,
    place_indexes: HashMap<BodySlot<PlaceId>, NominalTy>,
    place_index_writes: HashMap<BodySlot<PlaceId>, (NominalTy, DefinitionId)>,
    struct_inits: HashMap<BodySlot<ExprId>, ResolvedStructInit>,
    enum_constructors: HashMap<BodySlot<ExprId>, EnumConstructor>,
    exprs: Dense<Ty>,
    callable_coercions: HashMap<BodySlot<ExprId>, (Ty, NominalTy)>,
    interface_coercions: HashMap<BodySlot<ExprId>, ResolvedInterfaceCoercion>,
    locals: Dense<Ty>,
    places: Dense<Ty>,
    calls: HashMap<BodySlot<ExprId>, CallFact>,
    scalars: HashMap<BodySlot<ExprId>, ScalarValue>,
    pattern_scalars: HashMap<BodySlot<PatternId>, ScalarValue>,
    pattern_ranges: HashMap<BodySlot<PatternId>, (ScalarValue, ScalarValue)>,
    pattern_slots: HashMap<BodySlot<PatternId>, Vec<usize>>,
    pattern_fields: HashMap<BodySlot<PatternId>, Vec<DefinitionId>>,
    pattern_variants: HashMap<BodySlot<PatternId>, DefinitionId>,
    pattern_types: Dense<Ty>,
    constraints: HashMap<BodySlot<TypeRefId>, Option<NominalTy>>,
    type_refs: Dense<ResolvedTypeRef>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct BodyResults {
    arena: Option<LoweringId>,
    owners: Arc<HashMap<BodyOwner, Arc<BodyCheckResult>>>,
}

impl BodyCheckResult {
    /// Positive checking evidence recorded before diagnostic presentation limits.
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// Diagnostics stored relative to the body's source map, including the owner header.
    pub fn diagnostics(&self) -> &[AnchoredDiagnostic<BodyAnchor>] {
        &self.diagnostics
    }
}

impl BodyResults {
    fn for_owner_mut(&mut self, arena: LoweringId, owner: BodyOwner) -> &mut BodyCheckResult {
        assert_eq!(*self.arena.get_or_insert(arena), arena);
        Arc::make_mut(Arc::make_mut(&mut self.owners).entry(owner).or_default())
    }

    fn get(&self, id: impl BodyNode) -> Option<&BodyCheckResult> {
        (self.arena == Some(id.arena())).then_some(())?;
        self.owners.get(&id.body()?).map(Arc::as_ref)
    }

    fn get_mut(&mut self, id: impl BodyNode) -> &mut BodyCheckResult {
        self.for_owner_mut(
            id.arena(),
            id.body().expect("body fact requires a body node"),
        )
    }
}

/// Selected trait-associated constant access before executable lowering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAssociatedConst {
    /// Type selecting the implementation.
    pub receiver: Ty,
    /// Applied trait for implementation dispatch, absent for a direct inherent definition.
    pub interface: Option<NominalTy>,
    /// Canonical associated constant definition.
    pub member: DefinitionId,
}

/// Checked concrete/interface conversion and the implementation path it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedInterfaceCoercion {
    /// Selected script/host/upcast implementation category.
    pub implementation: ResolvedInterfaceImplementation,
    /// Source value type before interface conversion.
    pub concrete_type: Ty,
    /// Applied destination interface type.
    pub interface_type: NominalTy,
}

/// How an interface value obtains its implementation metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedInterfaceImplementation {
    /// A declared generic/projection bound supplies this complete application.
    /// The source type and requested destination remain on ResolvedInterfaceCoercion.
    Bound { interface: NominalTy },
    /// An interface-to-parent-interface conversion.
    Upcast,
    /// A selected declared implementation and its applied arguments.
    Declared {
        /// Canonical implementation identity.
        declaration: DefinitionId,
        /// Implementation arguments in binder order.
        arguments: Vec<Ty>,
    },
    /// Existing intrinsic protocol evidence materialized as a dispatch table.
    Intrinsic,
}

type StoredCall = ResolvedCall<BodySlot<ExprId>, DefinitionId>;

/// Recovery retains the checked parameter shapes, not a dispatch target.
/// Only a selected call may be projected into compiler-facing facts.
#[derive(Debug, Clone, PartialEq)]
enum CallFact {
    Selected(StoredCall),
    Template {
        method: DefinitionId,
        signature: AppliedCallSignature,
    },
}

impl CallFact {
    fn selected(&self) -> Option<&StoredCall> {
        match self {
            Self::Selected(call) => Some(call),
            Self::Template { .. } => None,
        }
    }
}

impl TypeTable {
    pub(crate) fn from_signatures(signature: Arc<SignatureFacts>) -> Self {
        Self {
            signature,
            bodies: BodyResults::default(),
        }
    }

    pub(super) fn into_signature_facts(self) -> Arc<SignatureFacts> {
        debug_assert!(self.bodies.owners.is_empty());
        self.signature
    }

    pub(super) fn record_body_diagnostics(
        &mut self,
        module: &Module,
        owner: BodyOwner,
        diagnostics: &mut [Diagnostic],
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let anchored = anchor_body(module, owner, diagnostics, cancel)?;
        self.bodies
            .for_owner_mut(module.nodes.arena(), owner)
            .diagnostics
            .extend(anchored);
        Ok(())
    }

    pub(crate) fn set_body_validity(&mut self, arena: LoweringId, owner: BodyOwner, valid: bool) {
        self.bodies.for_owner_mut(arena, owner).valid = valid;
    }

    /// Prepare scratch facts for just this owner, sharing the checked signatures.
    pub(super) fn trial_body(&self, owner: BodyOwner) -> Self {
        let mut trial = Self::from_signatures(self.shared_signatures());
        if let Some(body) = self.detached_body(owner) {
            trial.bodies.arena = self.bodies.arena;
            trial.restore_body(owner, Some(body));
        }
        trial
    }

    /// A trial may replace only its own body, not shared signatures or other owners.
    pub(super) fn commit_trial_body(&mut self, owner: BodyOwner, mut trial: Self) -> bool {
        if !Arc::ptr_eq(&self.signature, &trial.signature)
            || trial.bodies.owners.keys().any(|key| *key != owner)
        {
            return false;
        }
        if let Some(arena) = trial.bodies.arena {
            assert_eq!(*self.bodies.arena.get_or_insert(arena), arena);
        }
        self.restore_body(
            owner,
            Arc::make_mut(&mut trial.bodies.owners).remove(&owner),
        );
        true
    }

    pub(super) fn restore_body(&mut self, owner: BodyOwner, fact: Option<Arc<BodyCheckResult>>) {
        if let Some(fact) = fact {
            Arc::make_mut(&mut self.bodies.owners).insert(owner, fact);
        } else {
            Arc::make_mut(&mut self.bodies.owners).remove(&owner);
        }
    }

    /// Borrows the result for a checked owner slot in the matching module.
    pub fn body(&self, owner: BodyOwner) -> Option<&BodyCheckResult> {
        self.bodies.owners.get(&owner).map(Arc::as_ref)
    }

    pub(crate) fn detached_body(&self, owner: BodyOwner) -> Option<Arc<BodyCheckResult>> {
        self.bodies.owners.get(&owner).cloned()
    }

    /// Installs detached slots under a current arena after verifying projected local calls.
    pub(crate) fn bind_body(
        &mut self,
        arena: LoweringId,
        owner: BodyOwner,
        fact: &Arc<BodyCheckResult>,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        for call in fact.calls.values().filter_map(CallFact::selected).chain(
            fact.propagations
                .values()
                .flat_map(ResolvedPropagation::calls),
        ) {
            cancel.check()?;
            if let CallTarget::Function(id) = &call.target
                && !self.signature.function_slots.contains_key(id)
            {
                return Ok(false);
            }
        }
        self.install_body(arena, owner, fact.clone());
        Ok(true)
    }

    pub(super) fn install_body(
        &mut self,
        arena: LoweringId,
        owner: BodyOwner,
        fact: Arc<BodyCheckResult>,
    ) {
        assert_eq!(*self.bodies.arena.get_or_insert(arena), arena);
        self.restore_body(owner, Some(fact));
    }

    /// Borrows facts owned by this lowering's signature stage.
    pub fn signature_facts(&self) -> &SignatureFacts {
        &self.signature
    }

    pub(super) fn shared_signatures(&self) -> Arc<SignatureFacts> {
        self.signature.clone()
    }

    pub(crate) fn signature_mut(&mut self) -> &mut SignatureFacts {
        Arc::make_mut(&mut self.signature)
    }

    pub(crate) fn insert_pattern_type(&mut self, id: PatternId, ty: Ty) {
        self.bodies.get_mut(id).pattern_types.insert(id.index(), ty);
    }

    /// Returns a recorded pattern type, independent of variant, field or literal facts.
    pub fn pattern_type(&self, id: PatternId) -> Option<&Ty> {
        self.bodies.get(id)?.pattern_types.get(id.index())
    }

    fn store_call(&self, site: ExprId, call: ResolvedCall) -> StoredCall {
        let ResolvedCall {
            target,
            receiver,
            type_arguments,
            signature,
        } = call;
        let target = match target {
            CallTarget::Function(function) => {
                CallTarget::Function(self.signature.function_defs[&function].clone())
            }
            CallTarget::SourceFunction(id) => CallTarget::SourceFunction(id),
            CallTarget::TraitMethod { method, interface } => {
                CallTarget::TraitMethod { method, interface }
            }
            CallTarget::Value => CallTarget::Value,
            CallTarget::TerminatingCallee => CallTarget::TerminatingCallee,
        };
        let receiver = receiver.map(|receiver| {
            assert_eq!(receiver.arena(), site.arena());
            assert_eq!(receiver.owner(), site.owner());
            receiver.relative()
        });
        ResolvedCall {
            target,
            receiver,
            type_arguments,
            signature,
        }
    }

    fn project_call(&self, site: ExprId, call: &StoredCall) -> ResolvedCall {
        let target = match &call.target {
            CallTarget::Function(id) => CallTarget::Function(self.signature.function_slots[id]),
            CallTarget::SourceFunction(id) => CallTarget::SourceFunction(id.clone()),
            CallTarget::TraitMethod { method, interface } => CallTarget::TraitMethod {
                method: method.clone(),
                interface: interface.clone(),
            },
            CallTarget::Value => CallTarget::Value,
            CallTarget::TerminatingCallee => CallTarget::TerminatingCallee,
        };
        ResolvedCall {
            target,
            receiver: call.receiver.map(|slot| site.with_body_slot(slot.index())),
            type_arguments: call.type_arguments.clone(),
            signature: call.signature.clone(),
        }
    }
}

impl SignatureFacts {
    pub(super) fn register_functions(
        &mut self,
        functions: impl IntoIterator<Item = FunctionId>,
        declarations: &Declarations,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for function in functions {
            cancel.check()?;
            if let Some(id) = declarations.definition(ResolvedName::Function(function)) {
                self.function_defs.insert(function, id.clone());
                self.function_slots.insert(id.clone(), function);
            }
        }
        Ok(())
    }
}

impl TypeTable {
    pub(crate) fn insert_collection(&mut self, id: ExprId, fact: ResolvedCollection) {
        self.bodies
            .get_mut(id)
            .collections
            .insert(id.relative(), fact);
    }

    /// Records/replaces the selected iterator interfaces and element type under the matching node ID.
    pub(crate) fn insert_iteration(&mut self, id: ExprId, fact: ResolvedIteration) {
        self.bodies
            .get_mut(id)
            .iterations
            .insert(id.relative(), fact);
    }

    /// Records/replaces the receiver type retained for a protocol operation under the matching node ID.
    pub(crate) fn insert_protocol_receiver(&mut self, id: ExprId, ty: Ty) {
        self.bodies
            .get_mut(id)
            .protocol_receivers
            .insert(id.relative(), ty);
    }

    /// Records/replaces the index-mutation interface under the matching node ID.
    pub(crate) fn insert_place_index(&mut self, id: PlaceId, interface: NominalTy) {
        self.bodies
            .get_mut(id)
            .place_indexes
            .insert(id.relative(), interface);
    }

    pub(crate) fn insert_place_index_write(
        &mut self,
        id: PlaceId,
        interface: NominalTy,
        method: DefinitionId,
    ) {
        self.bodies
            .get_mut(id)
            .place_index_writes
            .insert(id.relative(), (interface, method));
    }

    /// Records/replaces the selected associated constant under the matching node ID.
    pub(crate) fn insert_associated_const(&mut self, expr: ExprId, fact: ResolvedAssociatedConst) {
        self.bodies
            .get_mut(expr)
            .associated_consts
            .insert(expr.relative(), fact);
    }
}

impl SignatureFacts {
    pub(crate) fn insert_implementation(
        &mut self,
        declaration: DefinitionId,
        trait_type: NominalTy,
        ty: Ty,
        parameters: Vec<NamedGenericParam>,
        bounds: super::GenericBounds,
        methods: HashMap<DefinitionId, FunctionId>,
    ) {
        self.implementations
            .entry((trait_type, ty))
            .or_insert(TraitImplementation {
                declaration,
                parameters,
                bounds,
                methods,
            });
    }

    pub(crate) fn implementation_entries(
        &self,
    ) -> impl Iterator<
        Item = (
            &DefinitionId,
            &NominalTy,
            &Ty,
            &[NamedGenericParam],
            &super::GenericBounds,
            &HashMap<DefinitionId, FunctionId>,
        ),
    > {
        self.implementations
            .iter()
            .map(|((trait_type, for_type), implementation)| {
                (
                    &implementation.declaration,
                    trait_type,
                    for_type,
                    implementation.parameters.as_slice(),
                    &implementation.bounds,
                    &implementation.methods,
                )
            })
    }
}

impl TypeTable {
    /// Records an attempted trait constraint in its owning declaration or body table.
    pub(crate) fn insert_constraint(&mut self, id: TypeRefId, target: Option<NominalTy>) {
        match id.owner() {
            HirOwner::Declaration => {
                let signature = self.signature_mut();
                signature.bind_arena(id.arena());
                signature.constraints.insert(id.relative(), target);
            }
            HirOwner::Body(_) => {
                self.bodies
                    .get_mut(id)
                    .constraints
                    .insert(id.relative(), target);
            }
        }
    }

    /// Records the resolved type and navigation target in its owning table.
    pub(crate) fn insert_type_ref(&mut self, id: TypeRefId, resolved: ResolvedTypeRef) {
        match id.owner() {
            HirOwner::Declaration => {
                let signature = self.signature_mut();
                signature.bind_arena(id.arena());
                signature.type_refs.insert(id.index(), resolved);
            }
            HirOwner::Body(_) => self
                .bodies
                .get_mut(id)
                .type_refs
                .insert(id.index(), resolved),
        }
    }

    /// Records/replaces the field semantic type under the matching node ID.
    pub(crate) fn insert_field_type(&mut self, field: FieldId, ty: Ty) {
        self.signature_mut().field_types.insert(field, ty);
    }

    /// Records/replaces the selected field definition under the matching node ID.
    pub(crate) fn insert_expr_field(&mut self, expr: ExprId, field: DefinitionId) {
        self.bodies
            .get_mut(expr)
            .expr_fields
            .insert(expr.relative(), field);
    }

    /// Records/replaces the selected assignment-field definition under the matching node ID.
    pub(crate) fn insert_place_field(&mut self, place: PlaceId, field: DefinitionId) {
        self.bodies
            .get_mut(place)
            .place_fields
            .insert(place.relative(), field);
    }

    /// Records/replaces the constructor field selections under the matching node ID.
    pub(crate) fn insert_struct_init(&mut self, expr: ExprId, target: ResolvedStructInit) {
        self.bodies
            .get_mut(expr)
            .struct_inits
            .insert(expr.relative(), target);
    }

    pub(crate) fn insert_expr(&mut self, id: ExprId, ty: Ty) {
        self.bodies.get_mut(id).exprs.insert(id.index(), ty);
    }

    /// Records/replaces the enum/variant constructor selection under the matching node ID.
    pub(crate) fn insert_enum_constructor(&mut self, id: ExprId, target: ResolvedEnumConstructor) {
        self.bodies
            .get_mut(id)
            .enum_constructors
            .insert(id.relative(), EnumConstructor::Resolved(target));
    }

    pub(crate) fn insert_incomplete_variant(
        &mut self,
        id: ExprId,
        variant: DefinitionId,
        application: Option<Ty>,
    ) {
        self.bodies.get_mut(id).enum_constructors.insert(
            id.relative(),
            EnumConstructor::IncompleteFields {
                variant,
                application,
            },
        );
    }

    pub(crate) fn insert_scalar(&mut self, id: ExprId, value: ScalarValue) {
        self.bodies.get_mut(id).scalars.insert(id.relative(), value);
    }

    pub(crate) fn insert_pattern_scalar(&mut self, id: PatternId, value: ScalarValue) {
        self.bodies
            .get_mut(id)
            .pattern_scalars
            .insert(id.relative(), value);
    }

    /// Records/replaces the checked pattern endpoints under the matching node ID.
    pub(crate) fn insert_pattern_range(
        &mut self,
        id: PatternId,
        start: ScalarValue,
        end: ScalarValue,
    ) {
        self.bodies
            .get_mut(id)
            .pattern_ranges
            .insert(id.relative(), (start, end));
    }

    pub(crate) fn insert_pattern_slots(&mut self, id: PatternId, slots: Vec<usize>) {
        self.bodies
            .get_mut(id)
            .pattern_slots
            .insert(id.relative(), slots);
    }

    /// Field slots in written child order, after checking the tuple or variant arity.
    pub(crate) fn pattern_slots(&self, id: PatternId) -> Option<&[usize]> {
        self.bodies
            .get(id)?
            .pattern_slots
            .get(&id.relative())
            .map(Vec::as_slice)
    }

    /// Records/replaces the field definitions in pattern field order under the matching node ID.
    pub(crate) fn insert_pattern_fields(&mut self, id: PatternId, fields: Vec<DefinitionId>) {
        self.bodies
            .get_mut(id)
            .pattern_fields
            .insert(id.relative(), fields);
    }

    /// Records/replaces the selected enum variant under the matching node ID.
    pub(crate) fn insert_pattern_variant(&mut self, id: PatternId, variant: DefinitionId) {
        self.bodies
            .get_mut(id)
            .pattern_variants
            .insert(id.relative(), variant);
    }

    pub(crate) fn insert_local(&mut self, id: LocalId, ty: Ty) {
        self.bodies.get_mut(id).locals.insert(id.index(), ty);
    }

    pub(crate) fn insert_place(&mut self, id: PlaceId, ty: Ty) {
        self.bodies.get_mut(id).places.insert(id.index(), ty);
    }

    pub(crate) fn insert_call(&mut self, id: ExprId, target: CallTarget, receiver: Option<ExprId>) {
        let fact = self.store_call(
            id,
            ResolvedCall {
                target,
                receiver,
                type_arguments: Vec::new(),
                signature: None,
            },
        );
        self.bodies
            .get_mut(id)
            .calls
            .insert(id.relative(), CallFact::Selected(fact));
    }

    pub(super) fn insert_method_template(
        &mut self,
        id: ExprId,
        method: DefinitionId,
        signature: AppliedCallSignature,
    ) {
        self.bodies
            .get_mut(id)
            .calls
            .insert(id.relative(), CallFact::Template { method, signature });
    }

    /// A unique method declaration on an incomplete receiver and its partial
    /// signature. For presentation only; this does not resolve the call.
    pub fn method_template(&self, id: ExprId) -> Option<(&DefinitionId, &AppliedCallSignature)> {
        match self.bodies.get(id)?.calls.get(&id.relative())? {
            CallFact::Template { method, signature } => Some((method, signature)),
            CallFact::Selected(_) => None,
        }
    }

    fn selected_call_mut(&mut self, id: ExprId) -> &mut StoredCall {
        let Some(CallFact::Selected(call)) = self.bodies.get_mut(id).calls.get_mut(&id.relative())
        else {
            unreachable!("application requires a selected call")
        };
        call
    }

    pub(crate) fn insert_type_arguments(&mut self, id: ExprId, arguments: Vec<Ty>) {
        self.selected_call_mut(id).type_arguments = arguments;
    }

    pub(crate) fn insert_call_signature(&mut self, id: ExprId, signature: AppliedCallSignature) {
        self.selected_call_mut(id).signature = Some(signature);
    }

    /// The produced value type includes checked capability and callable conversions.
    pub fn coerced_expr_type(&self, id: ExprId) -> Option<Ty> {
        self.callable_coercion(id)
            .and_then(|(_, interface)| traits::callable_signature(interface))
            .or_else(|| {
                self.interface_coercion(id)
                    .map(|coercion| Ty::interface(coercion.interface_type.clone()))
            })
            .or_else(|| self.expr_type(id))
    }

    /// Records/replaces the callable source type and destination interface under the matching node ID.
    pub(crate) fn insert_callable_coercion(
        &mut self,
        id: ExprId,
        receiver: Ty,
        interface: NominalTy,
    ) {
        self.bodies
            .get_mut(id)
            .callable_coercions
            .insert(id.relative(), (receiver, interface));
    }

    /// Records/replaces the checked interface conversion under the matching node ID.
    pub(crate) fn insert_interface_coercion(
        &mut self,
        id: ExprId,
        coercion: ResolvedInterfaceCoercion,
    ) {
        self.bodies
            .get_mut(id)
            .interface_coercions
            .insert(id.relative(), coercion);
    }
}

pub(crate) fn match_implementation(
    implemented_trait: &NominalTy,
    requested_trait: &NominalTy,
    pattern: &Ty,
    actual: &Ty,
    parameters: &[NamedGenericParam],
) -> Option<TypeSubstitution> {
    let bindings = match_implementation_header(
        implemented_trait,
        requested_trait,
        pattern,
        actual,
        parameters,
    )?;
    requested_trait
        .associated_types
        .iter()
        .all(|(member, expected)| {
            implemented_trait
                .associated_types
                .get(member)
                .is_some_and(|output| output.substitute(&bindings) == *expected)
        })
        .then_some(bindings)
}

/// Only the receiver and applied trait inputs determine impl binders. Associated
/// outputs are obligations to compare after substitution, never inference inputs.
pub(crate) fn match_implementation_header(
    implemented_trait: &NominalTy,
    requested_trait: &NominalTy,
    pattern: &Ty,
    actual: &Ty,
    parameters: &[NamedGenericParam],
) -> Option<TypeSubstitution> {
    if implemented_trait.declaration != requested_trait.declaration
        || implemented_trait.arguments.len() != requested_trait.arguments.len()
    {
        return None;
    }
    let mut bindings = TypeSubstitution::default();
    let mut pending = vec![(pattern, actual)];
    pending.extend(
        implemented_trait
            .arguments
            .iter()
            .zip(&requested_trait.arguments),
    );
    while let Some((pattern, actual)) = pending.pop() {
        match (pattern.kind(), actual.kind()) {
            (TyKind::Parameter(parameter), _)
                if parameters.iter().any(|p| &p.identity == parameter) =>
            {
                if let Some(bound) = bindings.get(parameter) {
                    if bound != actual {
                        return None;
                    }
                } else {
                    bindings.insert(parameter.clone(), actual.clone());
                }
            }
            (TyKind::Struct(left), TyKind::Struct(right))
            | (TyKind::ValueStruct(left), TyKind::ValueStruct(right))
            | (TyKind::NativeObject(left), TyKind::NativeObject(right))
            | (TyKind::Enum(left), TyKind::Enum(right))
            | (TyKind::Trait(left), TyKind::Trait(right)) => {
                if left.declaration != right.declaration
                    || left.arguments.len() != right.arguments.len()
                    || !left
                        .associated_types
                        .keys()
                        .eq(right.associated_types.keys())
                {
                    return None;
                }
                pending.extend(
                    left.associated_types
                        .values()
                        .zip(right.associated_types.values()),
                );
                pending.extend(left.arguments.iter().zip(&right.arguments));
            }
            (TyKind::Tuple(left), TyKind::Tuple(right)) if left.len() == right.len() => {
                pending.extend(left.iter().zip(right));
            }
            (
                TyKind::Function {
                    params: left,
                    result: left_result,
                },
                TyKind::Function {
                    params: right,
                    result: right_result,
                },
            ) if left.len() == right.len() => {
                pending.push((left_result, right_result));
                pending.extend(left.iter().zip(right));
            }
            (TyKind::Range(left, a), TyKind::Range(right, b)) if a == b => {
                pending.push((left, right))
            }
            (TyKind::Array(left), TyKind::Array(right)) => pending.push((left, right)),

            (left, right) if left == right => {}
            _ => return None,
        }
    }
    (parameters
        .iter()
        .all(|parameter| bindings.contains_key(parameter))
        && pattern.substitute(&bindings) == *actual
        && implemented_trait
            .arguments
            .iter()
            .zip(&requested_trait.arguments)
            .all(|(pattern, actual)| pattern.substitute(&bindings) == *actual))
    .then_some(bindings)
}

mod body_references;
pub(crate) mod persistent;
pub mod propagation;

impl TypeTable {
    /// Returns the static construction and insertion contracts for a collection literal.
    pub fn collection(&self, id: ExprId) -> Option<&ResolvedCollection> {
        self.bodies.get(id)?.collections.get(&id.relative())
    }

    /// Returns the recorded selected iterator interfaces and element type, or `None` when no such fact was recorded.
    pub fn iteration(&self, id: ExprId) -> Option<&ResolvedIteration> {
        self.bodies.get(id)?.iterations.get(&id.relative())
    }

    /// Returns the recorded receiver type retained for a protocol operation, or `None` when no such fact was recorded.
    pub fn protocol_receiver(&self, id: ExprId) -> Option<&Ty> {
        self.bodies.get(id)?.protocol_receivers.get(&id.relative())
    }

    /// Returns the checked Index interface used to read a place.
    pub fn place_index(&self, id: PlaceId) -> Option<&NominalTy> {
        self.bodies.get(id)?.place_indexes.get(&id.relative())
    }

    /// Returns the checked applied write interface and exact setter method identity.
    pub fn place_index_write(&self, id: PlaceId) -> Option<(&NominalTy, &DefinitionId)> {
        self.bodies
            .get(id)?
            .place_index_writes
            .get(&id.relative())
            .map(|(interface, method)| (interface, method))
    }
}

impl SignatureFacts {
    /// Returns the declared family requirements under this member's binders.
    /// An implementation inherits the trait requirements even when omitted.
    /// Its own written bounds remain on the separate definition.
    pub fn associated_type_parameters(
        &self,
        member: &DefinitionId,
    ) -> Option<&AssociatedTypeParameters> {
        self.associated_type_parameters.get(member)
    }

    /// Returns the recorded associated family output definition, or `None` when no such fact was recorded.
    pub fn associated_type_family(&self, member: &DefinitionId) -> Option<&AssociatedTypeFamily> {
        self.associated_type_families.get(member)
    }
}

impl TypeTable {
    /// Returns the recorded selected associated constant, or `None` when no such fact was recorded.
    pub fn associated_const(&self, expr: ExprId) -> Option<&ResolvedAssociatedConst> {
        self.bodies
            .get(expr)?
            .associated_consts
            .get(&expr.relative())
    }

    /// Returns the recorded constraint target, or `None` if unresolved or absent.
    pub fn constraint(&self, id: TypeRefId) -> Option<NominalTy> {
        match id.owner() {
            HirOwner::Declaration => self.signature.constraint(id),
            HirOwner::Body(_) => self
                .bodies
                .get(id)?
                .constraints
                .get(&id.relative())
                .cloned()
                .flatten(),
        }
    }

    pub(crate) fn has_constraint(&self, id: TypeRefId) -> bool {
        match id.owner() {
            HirOwner::Declaration => {
                self.signature.contains(id)
                    && self.signature.constraints.contains_key(&id.relative())
            }
            HirOwner::Body(_) => self
                .bodies
                .get(id)
                .is_some_and(|body| body.constraints.contains_key(&id.relative())),
        }
    }

    /// Returns a resolved or recovered type reference from the matching lowering.
    pub fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef> {
        match id.owner() {
            HirOwner::Declaration => self.signature.type_ref(id),
            HirOwner::Body(_) => self.bodies.get(id)?.type_refs.get(id.index()),
        }
    }
}

impl SignatureFacts {
    fn bind_arena(&mut self, arena: LoweringId) {
        assert_eq!(*self.arena.get_or_insert(arena), arena);
    }

    fn contains(&self, id: TypeRefId) -> bool {
        id.owner() == HirOwner::Declaration && self.arena == Some(id.arena())
    }

    pub(super) fn insert_declared_const_type(&mut self, id: ConstId, ty: Ty) {
        self.const_types.insert(id.index(), ty);
    }

    /// An explicitly declared constant type, independent of evaluation of the initializer.
    pub fn declared_const_type(&self, id: ConstId) -> Option<&Ty> {
        self.const_types.get(id.index())
    }

    /// Returns the recorded constraint target, or `None` if unresolved or absent.
    pub fn constraint(&self, id: TypeRefId) -> Option<NominalTy> {
        self.contains(id).then_some(())?;
        self.constraints.get(&id.relative()).cloned().flatten()
    }

    /// Returns a resolved declaration type reference from the matching lowering.
    pub fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef> {
        self.contains(id).then_some(())?;
        self.type_refs.get(id.index())
    }

    pub(crate) fn declaration_types(&self) -> impl Iterator<Item = &Ty> {
        self.type_refs.values().map(|reference| &reference.ty)
    }

    /// Returns the recorded semantic field type from the matching lowering.
    pub fn field_type(&self, field: FieldId) -> Option<Ty> {
        self.field_types.get(&field).cloned()
    }
}

impl TypeTable {
    /// Returns the recorded selected field definition, or `None` when no such fact was recorded.
    pub fn expr_field(&self, expr: ExprId) -> Option<&DefinitionId> {
        self.bodies.get(expr)?.expr_fields.get(&expr.relative())
    }

    /// Returns the recorded selected assignment-field definition, or `None` when no such fact was recorded.
    pub fn place_field(&self, place: PlaceId) -> Option<&DefinitionId> {
        self.bodies.get(place)?.place_fields.get(&place.relative())
    }

    /// Returns the recorded constructor field selections, or `None` when no such fact was recorded.
    pub fn struct_init(&self, expr: ExprId) -> Option<&ResolvedStructInit> {
        self.bodies.get(expr)?.struct_inits.get(&expr.relative())
    }

    /// Returns the recorded enum/variant constructor selection, or `None` when no such fact was recorded.
    pub fn enum_constructor(&self, id: ExprId) -> Option<&ResolvedEnumConstructor> {
        match self.bodies.get(id)?.enum_constructors.get(&id.relative())? {
            EnumConstructor::Resolved(target) => Some(target),
            EnumConstructor::IncompleteFields { .. } => None,
        }
    }

    /// Selected named variant and its applied enum type, when known.
    /// The selection survives invalid labels and does not imply checked slots.
    pub fn named_variant(&self, id: ExprId) -> Option<(&DefinitionId, Option<&Ty>)> {
        let body = self.bodies.get(id)?;
        match body.enum_constructors.get(&id.relative())? {
            EnumConstructor::Resolved(target) => {
                target.field_slots.as_ref()?;
                Some((target.variant.as_ref()?, body.exprs.get(id.index())))
            }
            EnumConstructor::IncompleteFields {
                variant,
                application,
            } => Some((variant, application.as_ref())),
        }
    }

    /// Returns the recorded checked scalar value, or `None` when no such fact was recorded.
    pub fn scalar_value(&self, id: ExprId) -> Option<&ScalarValue> {
        self.bodies.get(id)?.scalars.get(&id.relative())
    }

    /// Returns the recorded checked literal-pattern value, or `None` when no such fact was recorded.
    pub fn pattern_scalar_value(&self, id: PatternId) -> Option<&ScalarValue> {
        self.bodies.get(id)?.pattern_scalars.get(&id.relative())
    }

    /// Returns the recorded checked pattern endpoints, or `None` when no such fact was recorded.
    pub fn pattern_range(&self, id: PatternId) -> Option<&(ScalarValue, ScalarValue)> {
        self.bodies.get(id)?.pattern_ranges.get(&id.relative())
    }

    /// Returns resolved field definitions in written order, or `None` without a matched struct.
    /// An unknown, missing or duplicate label has no entry. Positional consumers
    /// need a complete mapping. Tooling can match the retained names in order.
    pub fn pattern_fields(&self, id: PatternId) -> Option<&[DefinitionId]> {
        self.bodies
            .get(id)?
            .pattern_fields
            .get(&id.relative())
            .map(Vec::as_slice)
    }

    /// Returns a selected enum variant with checked payload slots, including empty ones.
    pub fn pattern_variant(&self, id: PatternId) -> Option<&DefinitionId> {
        let body = self.bodies.get(id)?;
        let variant = body.pattern_variants.get(&id.relative())?;
        body.pattern_slots
            .contains_key(&id.relative())
            .then_some(variant)
    }

    /// Selected variant after owner and alias checking, even for an incomplete field list.
    /// Coverage and lowering require [`Self::pattern_variant`] instead.
    pub fn pattern_variant_target(&self, id: PatternId) -> Option<&DefinitionId> {
        self.bodies.get(id)?.pattern_variants.get(&id.relative())
    }

    /// Returns the recorded expression semantic type, or `None` when no such fact was recorded.
    pub fn expr_type(&self, id: ExprId) -> Option<Ty> {
        self.expr_type_ref(id).cloned()
    }

    pub(crate) fn expr_type_ref(&self, id: ExprId) -> Option<&Ty> {
        self.bodies.get(id)?.exprs.get(id.index())
    }

    /// Returns the recorded callable source type and destination interface, or `None` when no such fact was recorded.
    pub fn callable_coercion(&self, id: ExprId) -> Option<&(Ty, NominalTy)> {
        self.bodies.get(id)?.callable_coercions.get(&id.relative())
    }

    /// Returns the recorded checked interface conversion, or `None` when no such fact was recorded.
    pub fn interface_coercion(&self, id: ExprId) -> Option<&ResolvedInterfaceCoercion> {
        self.bodies.get(id)?.interface_coercions.get(&id.relative())
    }

    /// Returns the recorded local binding type, or `None` when no such fact was recorded.
    pub fn local_type(&self, id: LocalId) -> Option<Ty> {
        self.bodies.get(id)?.locals.get(id.index()).cloned()
    }

    /// Returns the recorded assignment-place type, or `None` when no such fact was recorded.
    pub fn place_type(&self, id: PlaceId) -> Option<Ty> {
        self.place_type_ref(id).cloned()
    }

    pub(crate) fn place_type_ref(&self, id: PlaceId) -> Option<&Ty> {
        self.bodies.get(id)?.places.get(id.index())
    }

    fn selected_call(&self, id: ExprId) -> Option<&StoredCall> {
        self.bodies.get(id)?.calls.get(&id.relative())?.selected()
    }

    /// A callable field can become a method when a trait enters scope.
    /// Only a direct function binding preempts implicit method selection.
    pub(crate) fn depends_on_method_scope(&self, id: ExprId) -> bool {
        !matches!(
            self.selected_call(id).map(|call| &call.target),
            Some(CallTarget::Function(_) | CallTarget::SourceFunction(_))
        )
    }

    /// Borrow the selected definition without projecting local slots or cloning substitutions.
    pub(super) fn call_definition(&self, id: ExprId) -> Option<&DefinitionId> {
        match &self.selected_call(id)?.target {
            CallTarget::Function(id) | CallTarget::SourceFunction(id) => Some(id),
            CallTarget::TraitMethod { method, .. } => Some(method),
            CallTarget::Value | CallTarget::TerminatingCallee => None,
        }
    }

    /// Returns the recorded selected callable and applied signature, or `None` when no such fact was recorded.
    pub fn call_resolution(&self, id: ExprId) -> Option<ResolvedCall> {
        Some(self.project_call(id, self.selected_call(id)?))
    }
}

#[cfg(test)]
mod tests;

/// Read-only access to recorded type syntax facts. A signature view does not expose body facts.
pub trait TypeReferenceFacts {
    /// Borrows the separately owned declaration facts.
    fn signature_facts(&self) -> &SignatureFacts;

    /// Resolves a type reference in the matching lowering, if checked.
    fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef>;
}

impl TypeReferenceFacts for SignatureFacts {
    fn signature_facts(&self) -> &SignatureFacts {
        self
    }

    fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef> {
        self.type_ref(id)
    }
}

impl TypeReferenceFacts for TypeTable {
    fn signature_facts(&self) -> &SignatureFacts {
        &self.signature
    }

    fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef> {
        self.type_ref(id)
    }
}
