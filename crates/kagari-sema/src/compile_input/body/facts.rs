//! Owner-scoped projections of recorded facts for semantic elaboration.
//!
//! Optional fields mean an operation does not use that kind of fact. Elaboration
//! must require the fields selected by its operation kind; an absent required
//! fact is an error, never permission to resolve source again.

use crate::{
    compile_input::body::CheckedBodyInput,
    resolver::resolved::ResolvedName,
    typeck::{
        scalar::ScalarValue,
        table::{
            ResolvedAssociatedConst, ResolvedCall, ResolvedCollection, ResolvedEnumConstructor,
            ResolvedInterfaceCoercion, ResolvedIteration, ResolvedStructInit,
            propagation::ResolvedPropagation,
        },
    },
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_hir::hir::ids::{ExprId, LocalId, ParamId, PatternId, PlaceId};
use kagari_types::ty::{NominalTy, Ty};

/// Recorded operation selections for one expression in an admitted body.
///
/// `ty` describes the source value before implicit callable/interface conversions.
/// A method-selector callee is structural syntax and need not have a value type.
/// Every actually emitted value must have a complete type after elaboration.
pub struct ExpressionFacts<'a> {
    /// Checked value type before implicit conversion; selector-only syntax may have none.
    pub ty: Option<Ty>,
    /// Final value type after the already-selected implicit conversions.
    pub result_type: Option<Ty>,
    /// Resolved binding identity for a named read or mutation root.
    pub binding: Option<ResolvedName>,
    /// Selected callable/protocol application, including its receiver and applied signature.
    pub call: Option<ResolvedCall>,
    /// Decoded constant value; no literal parsing is needed downstream.
    pub scalar: Option<&'a ScalarValue>,
    /// Canonical field declaration, independent of source spelling.
    pub field: Option<&'a DefinitionId>,
    /// Constructor fields in source order and fields supplied by an update base.
    /// Range expressions use the same facts, aligned with `start.into_iter().chain(end)`.
    pub structure: Option<&'a ResolvedStructInit>,
    /// Selected enum owner and variant for a constructor expression.
    pub enumeration: Option<&'a ResolvedEnumConstructor>,
    /// Associated member and proved interface; instantiated implementation selection remains downstream.
    pub associated_constant: Option<&'a ResolvedAssociatedConst>,
    /// Selected branch/residual contracts for `?`.
    pub propagation: Option<ResolvedPropagation>,
    /// The collection receiver and its selected static contracts.
    pub collection: Option<&'a ResolvedCollection>,
    /// Iterable/Iterator contracts recorded on the `for` iterable expression.
    pub iteration: Option<&'a ResolvedIteration>,
    /// Semantic receiver of a protocol application, which can differ from its operand type.
    pub protocol_receiver: Option<&'a Ty>,
    /// Concrete receiver and callable interface requiring a function-value adapter.
    pub callable_conversion: Option<&'a (Ty, NominalTy)>,
    /// Selected interface materialization or upcast after producing the source value.
    pub interface_conversion: Option<&'a ResolvedInterfaceCoercion>,
}

/// Recorded root and field/index facts for a mutation target.
pub struct PlaceFacts<'a> {
    /// Checked stored value type, distinct from whether computing the address completes.
    pub ty: Option<Ty>,
    /// Resolved binding identity for a named read or mutation root.
    pub binding: Option<ResolvedName>,
    /// Canonical field declaration, independent of source spelling.
    pub field: Option<&'a DefinitionId>,
    /// Applied read interface, including reads needed by compound mutation.
    pub index_read: Option<&'a NominalTy>,
    /// Applied write interface and its selected setter member.
    pub index_write: Option<(&'a NominalTy, &'a DefinitionId)>,
}

/// Checked scalar, constructor and field selections for a pattern.
///
/// A bare name can select a constant or unit variant instead of its provisional
/// local binding. Consumers inspect these selections before treating it as a binder.
pub struct PatternFacts<'a> {
    /// Decoded constant value; no literal parsing is needed downstream.
    pub scalar: Option<&'a ScalarValue>,
    /// Evaluated lower/upper range endpoints; inclusivity stays on the pattern node.
    pub range: Option<&'a (ScalarValue, ScalarValue)>,
    /// Checked positional projections aligned with explicit tuple or variant children.
    pub slots: Option<&'a [usize]>,
    /// Canonical struct fields aligned with source pattern-field order.
    pub fields: Option<&'a [DefinitionId]>,
    /// Selected variant, including a bare name that does not introduce a binding.
    pub variant: Option<&'a DefinitionId>,
    /// Structural/resolved pattern classification shared with completion analysis.
    pub irrefutable: bool,
}

impl<'a> CheckedBodyInput<'a> {
    /// Projects operation facts only after validating the expression's complete local identity.
    pub fn expression_facts(self, id: ExprId) -> Option<ExpressionFacts<'a>> {
        self.expression(id)?;
        Some(ExpressionFacts {
            ty: self.types.expr_type(id),
            result_type: self.types.coerced_expr_type(id),
            binding: self.names.expr_resolution(id),
            call: self.types.call_resolution(id),
            scalar: self.types.scalar_value(id),
            field: self.types.expr_field(id),
            structure: self.types.struct_init(id),
            enumeration: self.types.enum_constructor(id),
            associated_constant: self.types.associated_const(id),
            propagation: self.types.propagation(id),
            collection: self.types.collection(id),
            iteration: self.types.iteration(id),
            protocol_receiver: self.types.protocol_receiver(id),
            callable_conversion: self.types.callable_coercion(id),
            interface_conversion: self.types.interface_coercion(id),
        })
    }

    /// Projects mutation facts only for a place in this body.
    pub fn place_facts(self, id: PlaceId) -> Option<PlaceFacts<'a>> {
        self.place(id)?;
        Some(PlaceFacts {
            ty: self.types.place_type(id),
            binding: self.names.place_resolution(id),
            field: self.types.place_field(id),
            index_read: self.types.place_index(id),
            index_write: self.types.place_index_write(id),
        })
    }

    /// Projects pattern selections only for a pattern in this body.
    pub fn pattern_facts(self, id: PatternId) -> Option<PatternFacts<'a>> {
        self.pattern(id)?;
        Some(PatternFacts {
            scalar: self.types.pattern_scalar_value(id),
            range: self.types.pattern_range(id),
            slots: self.types.pattern_slots(id),
            fields: self.types.pattern_fields(id),
            variant: self.types.pattern_variant(id),
            irrefutable: self.names.pattern_is_irrefutable(self.nodes, id),
        })
    }

    /// Returns a checked local type, including closure parameters and captures.
    pub fn local_type(self, id: LocalId) -> Option<Ty> {
        self.owns(id.arena(), id.owner())
            .then(|| self.types.local_type(id))
            .flatten()
    }

    /// Returns the authored binding range for a checked local in this body.
    pub fn local_span(self, id: LocalId) -> Option<Span> {
        self.local_type(id)?;
        Some(self.nodes.try_local(id)?.1)
    }

    /// Returns a parameter type from the matching enclosing function signature.
    pub fn parameter_type(self, id: ParamId) -> Option<&'a Ty> {
        if !self.owns(id.arena(), id.owner()) {
            return None;
        }
        self.signature?
            .params
            .get(id.index())
            .filter(|parameter| parameter.id == id)
            .map(|parameter| &parameter.ty)
    }
}
