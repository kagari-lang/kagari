//! Declaration contracts available to elaboration and substitution-dependent planning.

use crate::{
    CheckedAnalysis,
    aggregates::AggregateCatalog,
    compile_input::declarations::ConstantValue,
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    semantic::signatures::BodySignatures,
    typeck::{scalar::ScalarValue, table::SignatureFacts},
    typed_imports::{constants::ImportedConstants, statics::ImportedStatics},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::{collections::HashMap, hir::ids::ConstId};
use kagari_types::ty::Ty;

/// Borrowed declaration environment of one admitted module.
///
/// The fields share the checked snapshot's storage. This view exposes no body
/// node storage, inference workspace, database callback or mutable fact table.
/// Generic binders and projections retain their definition scope; instance
/// planning must use these same contracts when applying type arguments.
#[derive(Clone, Copy)]
pub struct CheckedEnvironment<'a> {
    declarations: &'a Declarations,
    signatures: &'a BodySignatures,
    signature_facts: &'a SignatureFacts,
    aggregates: &'a AggregateCatalog,
    statics: &'a ImportedStatics,
    constants: &'a ImportedConstants,
    local_constants: &'a HashMap<ConstId, ScalarValue>,
    local_constant_types: &'a HashMap<ConstId, Ty>,
}

impl<'a> CheckedEnvironment<'a> {
    pub(super) fn new(module: &'a CheckedAnalysis) -> Self {
        Self {
            declarations: &module.declarations,
            signatures: module.typed.signatures(),
            signature_facts: module.signatures.facts().signature_facts(),
            aggregates: &module.aggregates,
            statics: &module.imported_statics,
            constants: &module.imported_constants,
            local_constants: module.typed.const_values(),
            local_constant_types: module.typed.consts(),
        }
    }

    /// Returns the canonical declaration selected by a resolved local/imported name.
    pub fn definition(self, name: ResolvedName) -> Option<&'a DefinitionId> {
        self.declarations.definition(name)
    }

    /// Borrows the already evaluated scalar selected by a local or imported constant binding.
    ///
    /// Import aliases select the same original fact. Missing values are not evaluated
    /// here: admission and constant checking own that work before elaboration.
    pub fn constant_value(self, binding: &ResolvedName) -> Option<&'a ScalarValue> {
        match binding {
            ResolvedName::Const(id) => self.local_constants.get(id),
            ResolvedName::Definition(id) => self.constants.get(id).map(|constant| &constant.value),
            _ => None,
        }
    }

    /// Borrows a local constant's checked type and value together.
    ///
    /// The numeric `ConstId` requires this module's declaration context. Foreign
    /// constants are selected through their canonical import records instead.
    pub fn local_constant(self, id: ConstId) -> Option<ConstantValue<'a>> {
        Some(ConstantValue {
            ty: self.local_constant_types.get(&id)?,
            value: self.local_constants.get(&id)?,
        })
    }

    /// Returns the canonical identity of a checked runtime static selected by a binding.
    ///
    /// This only projects the checked declaration/type contract. It neither allocates
    /// a runtime slot nor executes an initializer; instance planning owns that demand.
    pub fn static_declaration(self, binding: &ResolvedName) -> Option<&'a DefinitionId> {
        match binding {
            ResolvedName::Static(id) => {
                self.signatures.static_type(*id)?;
                self.definition(ResolvedName::Static(*id))
            }
            ResolvedName::Definition(id) => self.statics.get(id).map(|item| &item.declaration),
            _ => None,
        }
    }

    /// Borrows declaration identities, binders and source sites.
    pub fn declarations(self) -> &'a Declarations {
        self.declarations
    }

    /// Borrows normalized local callable and static contracts.
    pub fn signatures(self) -> &'a BodySignatures {
        self.signatures
    }

    /// Checked declaration types, including aliases with no body or layout.
    /// The iterator exposes no syntax keys and grants no executable authority.
    pub fn declaration_types(self) -> impl Iterator<Item = &'a Ty> {
        self.signature_facts.declaration_types()
    }

    /// Borrows the fixed nominal/trait environment used to select implementations.
    pub fn aggregates(self) -> &'a AggregateCatalog {
        self.aggregates
    }
}
