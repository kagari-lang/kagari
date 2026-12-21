//! Public inherent members, including the declaring impl and receiver scope.
use crate::{
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        identity::last_segment,
        named::{
            correspondence::normalization::{
                DefinitionNormalization, NormalizeDefinitions, map_sequence,
            },
            verify::applied_signature_matches,
        },
    },
    slots::FunctionTypeFacts,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    ty::{GenericBound, GenericParam, Ty},
};

/// Only publicly callable members are exported. Private and parent-visible
/// methods remain absent, independently of their executable function records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InherentTable {
    pub declaration: DefinitionId,
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub for_type: Ty,
    pub methods: Vec<FnDecl>,
}

impl NormalizeDefinitions for InherentTable {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(InherentTable {
            declaration: mapper.reference(&self.declaration)?,
            name: self.name.clone(),
            generic_params: map_sequence(&self.generic_params, |value| {
                value.normalize_definitions(mapper)
            })?,
            bounds: map_sequence(&self.bounds, |value| value.normalize_definitions(mapper))?,
            for_type: self.for_type.normalize_definitions(mapper)?,
            methods: map_sequence(&self.methods, |value| value.normalize_definitions(mapper))?,
        })
    }
}

impl DefinitionReferences for InherentTable {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        for parameter in &self.generic_params {
            parameter.visit_definition_ids(visit, cancel)?;
        }
        for bound in &self.bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        // Inherent ownership requires the constructor declaration even
        // when the receiver itself has a built-in representation.
        if let Some(constructor) = NativeTypeConstructor::from_receiver(&self.for_type) {
            visit(&constructor.declaration())?;
        }
        self.for_type.visit_definition_ids(visit, cancel)?;
        for method in &self.methods {
            method.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

/// Native exports share the registered template's signature and binder scopes.
/// A public member table cannot redefine an installed callable's declaration.
pub fn native_signatures_match(items: &[PublicItem], declarations: &[NativeDeclaration]) -> bool {
    items.iter().all(|item| {
        let PublicItem::InherentTable(table) = item else {
            return true;
        };
        table.methods.iter().all(|method| {
            if matches!(method.implementation, CallableImplementation::Script) {
                return true;
            }
            if !matches!(method.implementation, CallableImplementation::Native(_)) {
                return false;
            }
            let Some(id) = (table.declaration)
                .child(DefinitionKind::Method, &method.signature.name, 0)
                .ok()
            else {
                return false;
            };
            let Some(declaration) = declarations.iter().find(|item| item.declaration == id) else {
                return false;
            };
            let mut function = method.clone();
            function.signature.generic_params = table
                .generic_params
                .iter()
                .chain(&method.signature.generic_params)
                .cloned()
                .collect();
            let Ok(bounds) = GenericBound::normalize(
                table.bounds.iter().chain(&method.signature.bounds).cloned(),
                &CancellationToken::default(),
            ) else {
                return false;
            };
            function.signature.bounds = bounds;
            function == declaration.function
        })
    })
}

/// Compare an exported method with its executable body after applying the
/// impl-owned and method-owned binders in their original order.
pub fn executable_signature_matches(
    items: &[PublicItem],
    identity: &ConcreteFunctionIdentity,
    semantic: &impl FunctionTypeFacts,
    cancel: &CancellationToken,
) -> bool {
    let Some(member) = last_segment(&identity.declaration) else {
        return identity.generated.is_some() && identity.declaration.is_root();
    };
    if member.kind != DefinitionKind::Method || member.occurrence != 0 {
        return true;
    }
    let Some(table) = items.iter().find_map(|item| match item {
        PublicItem::InherentTable(table)
            if (identity.declaration).parent() == Some(&table.declaration) =>
        {
            Some(table)
        }
        _ => None,
    }) else {
        return true;
    };
    let Some(method) = table
        .methods
        .iter()
        .find(|method| method.signature.name == member.name)
    else {
        return true;
    };
    if !matches!(method.implementation, CallableImplementation::Script) {
        return false;
    }
    applied_signature_matches(method, &table.generic_params, identity, semantic, cancel)
}
