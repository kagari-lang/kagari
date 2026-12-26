//! Declaration references exposed by checked body projections.

use crate::typeck::table::{
    BodyCheckResult, CallFact, CallTarget, EnumConstructor, ResolvedInterfaceImplementation,
    StoredCall, TypeTable,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl TypeTable {
    /// Visits body facts once for compilation admission, without walking signature-stage
    /// records, the import environment, or the declaration inventory again.
    pub(crate) fn visit_body_definition_ids(
        &self,
        visit: impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let mut visit = visit;
        check_cancel(cancel)?;
        for body in self.bodies.owners.values() {
            body.visit_definition_ids(&mut visit, cancel)?;
        }
        Ok(())
    }
}

impl BodyCheckResult {
    pub(crate) fn visit_definition_ids(
        &self,
        visit: impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut refs = BodyReferences { visit, cancel };
        for ty in self
            .exprs
            .values()
            .chain(self.locals.values())
            .chain(self.places.values())
            .chain(self.protocol_receivers.values())
        {
            refs.record(ty)?;
        }
        for id in self
            .expr_fields
            .values()
            .chain(self.place_fields.values())
            .chain(self.pattern_variants.values())
        {
            refs.definition(id)?;
        }
        for fields in self.pattern_fields.values() {
            check_cancel(cancel)?;
            for id in fields {
                refs.definition(id)?;
            }
        }
        for interface in self.place_indexes.values() {
            refs.record(interface)?;
        }
        for (interface, method) in self.place_index_writes.values() {
            refs.record(interface)?;
            refs.definition(method)?;
        }
        for fact in self.calls.values() {
            match fact {
                CallFact::Selected(call) => refs.call(call)?,
                CallFact::Template { method, signature } => {
                    refs.definition(method)?;
                    refs.record(&signature.params)?;
                    refs.record(&signature.return_type)?;
                }
            }
        }
        for propagation in self.propagations.values() {
            for call in propagation.calls() {
                refs.call(call)?;
            }
            refs.record(&propagation.return_type)?;
            refs.definition(&propagation.failure_variant)?;
            refs.definition(&propagation.success_variant)?;
        }
        for collection in self.collections.values() {
            refs.record(&collection.receiver)?;
            refs.record(&collection.constructor)?;
            if let Some(insertion) = &collection.insertion {
                refs.record(insertion)?;
            }
        }
        for iteration in self.iterations.values() {
            refs.record(&iteration.into_interface)?;
            refs.record(&iteration.iterator)?;
            refs.record(&iteration.next_interface)?;
            refs.record(&iteration.item)?;
        }
        for constant in self.associated_consts.values() {
            refs.definition(&constant.member)?;
            refs.record(&constant.receiver)?;
            if let Some(interface) = &constant.interface {
                refs.record(interface)?;
            }
        }
        for init in self.struct_inits.values() {
            refs.definition(&init.structure)?;
            for id in init.fields.iter().flatten().chain(&init.base_fields) {
                refs.definition(id)?;
            }
        }
        for init in self.enum_constructors.values() {
            match init {
                EnumConstructor::Resolved(init) => {
                    refs.definition(&init.enumeration)?;
                    if let Some(variant) = &init.variant {
                        refs.definition(variant)?;
                    }
                }
                EnumConstructor::IncompleteFields {
                    variant,
                    application,
                } => {
                    refs.definition(variant)?;
                    if let Some(ty) = application {
                        refs.record(ty)?;
                    }
                }
            }
        }
        for (receiver, interface) in self.callable_coercions.values() {
            refs.record(receiver)?;
            refs.record(interface)?;
        }
        for coercion in self.interface_coercions.values() {
            refs.record(&coercion.concrete_type)?;
            refs.record(&coercion.interface_type)?;
            match &coercion.implementation {
                ResolvedInterfaceImplementation::Bound { interface } => refs.record(interface)?,
                ResolvedInterfaceImplementation::Declared {
                    declaration,
                    arguments,
                } => {
                    refs.definition(declaration)?;
                    refs.record(arguments)?;
                }
                ResolvedInterfaceImplementation::Upcast
                | ResolvedInterfaceImplementation::Intrinsic => {}
            }
        }
        check_cancel(cancel)
    }
}

struct BodyReferences<'a, F> {
    visit: F,
    cancel: &'a CancellationToken,
}

impl<F: FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>> BodyReferences<'_, F> {
    fn definition(&mut self, id: &DefinitionId) -> Result<(), DefinitionReferenceError> {
        check_cancel(self.cancel)?;
        (self.visit)(id)
    }

    fn record(
        &mut self,
        record: &impl DefinitionReferences,
    ) -> Result<(), DefinitionReferenceError> {
        record.visit_definition_ids(&mut self.visit, self.cancel)
    }

    fn call(&mut self, call: &StoredCall) -> Result<(), DefinitionReferenceError> {
        match &call.target {
            CallTarget::SourceFunction(id) => self.definition(id)?,
            CallTarget::TraitMethod { method, interface } => {
                self.definition(method)?;
                self.record(interface)?;
            }
            CallTarget::TerminatingCallee | CallTarget::Function(_) | CallTarget::Value => {}
        }
        self.record(&call.type_arguments)?;
        if let Some(signature) = &call.signature {
            self.record(&signature.params)?;
            self.record(&signature.return_type)?;
        }
        Ok(())
    }
}
