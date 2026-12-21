//! Selected initializer and function body queries.

use super::views::ModuleView;
#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    AnalysisResult,
    aggregates::AggregateCatalog,
    analysis::{eligibility::BodyEligibility, error::AnalysisError},
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    semantic::{body::ModuleFacts, selection::BodySelection},
    typeck::{
        BodyInputs,
        check::check_bodies_controlled,
        table::{ResolvedCall, ResolvedTypeRef, TypeTable},
    },
    typed_imports::{
        constants::ImportedConstants, functions::ImportedFunctions, statics::ImportedStatics,
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::{
    hir::{
        expr::ExprView,
        ids::{BodyOwner, ExprId, HirOwner, PlaceId, TypeRefId},
        nodes::BodyRoot,
    },
    lower::LoweredModule,
};
use kagari_source::{diagnostic::Diagnostic, source::SourceFile};
use kagari_types::ty::{NominalTy, Ty};

#[cfg(test)]
mod tests;

/// Facts for one owner, paired with the exact lowering that owns its root and ranges.
/// Qualified IDs from another owner or snapshot never select a coincident slot.
#[derive(Debug)]
pub struct BodyView<'a> {
    lowered: &'a LoweredModule,
    definition: DefinitionId,
    owner: BodyOwner,
    root: BodyRoot,
    shared_valid: bool,
    names: ResolvedNames,
    declarations: Declarations,
    typed: AnalysisResult<ModuleFacts>,
    aggregates: AggregateCatalog,
    imported_functions: ImportedFunctions,
    imported_statics: ImportedStatics,
    imported_constants: ImportedConstants,
}

impl<'a> ModuleView<'a> {
    /// Checks a selected source body and its constant prerequisites. Functions also
    /// need runtime initializer facts and lexical ancestors' scopes. Unrelated function
    /// bodies are not checked. An absent, foreign or bodyless definition returns `None`.
    pub fn body(
        &self,
        definition: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<Option<BodyView<'a>>, AnalysisError> {
        let signed = self.signed(cancel)?;
        let Some((owner, selection)) =
            signed
                .declarations
                .definition_target(definition)
                .and_then(|target| match target {
                    ResolvedName::Function(id) => {
                        Some((BodyOwner::Function(id), BodySelection::Function(id)))
                    }
                    ResolvedName::Const(id) => {
                        Some((BodyOwner::Const(id), BodySelection::Constants))
                    }
                    ResolvedName::Static(id) => {
                        Some((BodyOwner::Static(id), BodySelection::Initializers))
                    }
                    _ => None,
                })
        else {
            return Ok(None);
        };
        let Some(root) = self.lowered().module.nodes.body_root(owner) else {
            return Ok(None);
        };
        let signatures = self.project.signature_facts(cancel)?;
        let const_limits = self.project.inputs.const_limits();
        let id = self.source().id();
        let environment = signatures
            .body_environments(
                &[id].into_iter().collect(),
                const_limits,
                |id| self.project.supplied(id),
                cancel,
            )?
            .remove(&id)
            .expect("selected module environment");
        let names = if matches!(selection, BodySelection::Constants) {
            environment.resolver.constant_names().clone()
        } else {
            environment.resolver.finish(selection)?
        };
        let declarations = signed
            .declarations
            .with_bindings(self.lowered(), &names, cancel);
        let catalog = environment.aggregates.scope(cancel)?;
        let typed = check_bodies_controlled(
            self.lowered(),
            &names,
            &declarations,
            BodyInputs {
                prior: None,
                const_limits,
                selection,
                signatures: &signed.signatures,
                body_signatures: &environment.signatures,
                imported_functions: &environment.imported_functions,
                imported_statics: &environment.imported_statics,
                imported_constants: &environment.imported_constants,
                constants: environment.constants.as_deref(),
                aggregates: &catalog,
                body_reuse: environment.body_reuse,
            },
            cancel,
        )?;
        #[cfg(test)]
        checkpoint(Checkpoint::Publish);
        cancel.check()?;
        Ok(Some(BodyView {
            lowered: self.lowered(),
            definition: definition.clone(),
            owner,
            root,
            shared_valid: signatures.shared_valid,
            names,
            declarations,
            typed,
            aggregates: environment.aggregates,
            imported_functions: environment.imported_functions,
            imported_statics: environment.imported_statics,
            imported_constants: environment.imported_constants,
        }))
    }
}

impl<'a> BodyView<'a> {
    /// Declaration identity of the selected body.
    pub fn owner(&self) -> &DefinitionId {
        &self.definition
    }

    /// Qualified structural owner in the matching lowering.
    pub fn body_owner(&self) -> BodyOwner {
        self.owner
    }

    /// Root of this body, qualified by its lowering and owner.
    pub fn root(&self) -> BodyRoot {
        self.root
    }

    /// Exact source revision of this body.
    pub fn source(&self) -> &'a SourceFile {
        &self.lowered.source
    }

    /// Exact lowering of this body.
    pub fn lowered(&self) -> &'a LoweredModule {
        self.lowered
    }

    /// Whether the body completed under valid shared inputs, before diagnostic truncation.
    pub fn is_valid(&self) -> bool {
        self.shared_valid && self.typed.facts().body_is_valid(self.owner)
    }

    /// Positive completion evidence for the selected owner, not executable admission.
    pub fn eligibility(&self) -> BodyEligibility {
        if self.is_valid() {
            BodyEligibility::Complete
        } else {
            BodyEligibility::Unavailable
        }
    }

    /// Diagnostics for the selected body and its constant/initializer prerequisites.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        self.typed.diagnostics()
    }

    /// Declaration sites including bindings resolved for this query.
    pub fn declarations(&self) -> &Declarations {
        &self.declarations
    }

    /// The selected expression if its complete arena and owner match.
    pub fn expr(&self, id: ExprId) -> Option<ExprView<'_>> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.lowered.module.nodes.try_expr(id)
    }

    /// Reads the matching body source map, not a span from another revision.
    pub fn expr_span(&self, id: ExprId) -> Option<Span> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.lowered.module.nodes.try_expr_span(id)
    }

    /// Checked or recovered type of a matching expression.
    pub fn expr_type(&self, id: ExprId) -> Option<&Ty> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().expr_type_ref(id)
    }

    /// Projects a matching call's selected target and applied signature.
    pub fn call(&self, id: ExprId) -> Option<ResolvedCall> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().call_resolution(id)
    }

    /// Receiver type for a matching protocol operation.
    pub fn protocol_receiver(&self, id: ExprId) -> Option<&Ty> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().protocol_receiver(id)
    }

    /// Checked or recovered type of a matching assignment place.
    pub fn place_type(&self, id: PlaceId) -> Option<&Ty> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().place_type_ref(id)
    }

    /// Index interface for a matching assignment place read.
    pub fn place_index(&self, id: PlaceId) -> Option<&NominalTy> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().place_index(id)
    }

    /// Index interface and selected setter for a matching assignment place write.
    pub fn place_index_write(&self, id: PlaceId) -> Option<(&NominalTy, &DefinitionId)> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().place_index_write(id)
    }

    /// Projects the lexical binding of a matching assignment-place root.
    pub fn place_resolution(&self, id: PlaceId) -> Option<ResolvedName> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.names.place_resolution(id)
    }

    /// Resolves type syntax belonging to this body, not a declaration or another owner.
    pub fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.type_table().type_ref(id)
    }

    /// Projects the recorded lexical binding of a matching expression.
    pub fn resolution(&self, id: ExprId) -> Option<ResolvedName> {
        (id.owner() == HirOwner::Body(self.owner)).then_some(())?;
        self.names.expr_resolution(id)
    }

    /// Borrows the name facts, including the prerequisites used by this body.
    pub fn names(&self) -> &ResolvedNames {
        &self.names
    }

    /// Borrows the typed facts, including the prerequisites used by this body.
    pub fn type_table(&self) -> &TypeTable {
        self.facts().type_table()
    }

    /// Borrows the selected body's facts and normalized prerequisite signatures.
    pub fn facts(&self) -> &ModuleFacts {
        self.typed.facts()
    }

    /// Aggregate and implementation contracts visible to this body.
    pub fn aggregates(&self) -> &AggregateCatalog {
        &self.aggregates
    }

    /// Callable contracts available through this body's imports.
    pub fn imported_functions(&self) -> &ImportedFunctions {
        &self.imported_functions
    }

    /// Runtime static contracts available through this body's imports.
    pub fn imported_statics(&self) -> &ImportedStatics {
        &self.imported_statics
    }

    /// Constant contracts checked as prerequisites for this body.
    pub fn imported_constants(&self) -> &ImportedConstants {
        &self.imported_constants
    }
}
