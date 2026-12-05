//! Native declaration identities and the members supplied by their records.
use crate::declarations::module::ModuleDecl;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::{DefinitionId, DefinitionIdError},
    },
};
use kagari_types::declaration::DeclarationError;
use std::collections::BTreeSet;

fn invalid(error: DefinitionIdError) -> DeclarationError {
    DeclarationError(format!("invalid native identity: {error}"))
}

impl ModuleDecl {
    /// Collect names supplied by this module's records, including implicit members.
    /// References, aliases and implementation binding targets do not declare names.
    pub fn declared_definitions(
        &self,
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<DefinitionId>, DeclarationError> {
        if !self.declaration_count_valid() {
            return Err(DeclarationError("too many native declarations".into()));
        }
        let mut declared = BTreeSet::new();
        let mut insert = |id: DefinitionId| {
            cancel
                .check()
                .map_err(|_| DeclarationError("native identity collection cancelled".into()))?;
            declared.insert(id);
            Ok::<_, DeclarationError>(())
        };
        let root = DefinitionId::root(self.identity.clone()).map_err(invalid)?;
        insert(root.clone())?;
        for ty in &self.types {
            let owner = root
                .child(ty.kind.definition_kind(), &ty.name, 0)
                .map_err(invalid)?;
            for field in &ty.fields {
                insert(
                    owner
                        .child(DefinitionKind::Field, &field.name, 0)
                        .map_err(invalid)?,
                )?;
            }
            for variant in &ty.variants {
                insert(Self::variant_id(&owner, &variant.name)?)?;
            }
            insert(owner)?;
        }
        for contract in &self.traits {
            let owner = root
                .child(DefinitionKind::Trait, &contract.name, 0)
                .map_err(invalid)?;
            for method in &contract.methods {
                insert(Self::method_id(&owner, &method.signature.name)?)?;
            }
            for (kind, member) in contract
                .associated_types
                .iter()
                .map(|member| (DefinitionKind::AssociatedType, &member.declaration))
                .chain(
                    contract
                        .associated_consts
                        .iter()
                        .map(|member| (DefinitionKind::Const, &member.declaration)),
                )
            {
                if member.parent() != Some(&owner)
                    || member.kind() != Some(kind)
                    || member.occurrence() != Some(0)
                    || !member.name().is_some_and(|name| !name.is_empty())
                {
                    return Err(DeclarationError(
                        "invalid native associated member identity".into(),
                    ));
                }
                insert(member.clone())?;
            }
            insert(owner)?;
        }
        for function in &self.functions {
            insert(
                root.child(DefinitionKind::Function, &function.signature.name, 0)
                    .map_err(invalid)?,
            )?;
        }
        for (index, implementation) in self.implementations.iter().enumerate() {
            let owner = self.implementation_id(index)?;
            for method in &implementation.methods {
                insert(Self::method_id(&owner, &method.signature.name)?)?;
            }
            if let Some(interface) = &implementation.trait_type {
                for member in interface.associated_types.keys() {
                    let name = member
                        .name()
                        .filter(|name| !name.is_empty())
                        .ok_or_else(|| {
                            DeclarationError("missing native associated member name".into())
                        })?;
                    if member.parent() != Some(&interface.declaration)
                        || member.kind() != Some(DefinitionKind::AssociatedType)
                        || member.occurrence() != Some(0)
                    {
                        return Err(DeclarationError(
                            "invalid native associated output identity".into(),
                        ));
                    }
                    insert(
                        owner
                            .child(DefinitionKind::AssociatedType, name, 0)
                            .map_err(invalid)?,
                    )?;
                }
            }
            insert(owner)?;
        }
        Ok(declared)
    }

    /// Construct a top-level identity. This does not establish declaration membership.
    pub fn definition(
        &self,
        kind: DefinitionKind,
        name: &str,
    ) -> Result<DefinitionId, DeclarationError> {
        DefinitionId::root(self.identity.clone())
            .and_then(|root| root.child(kind, name, 0))
            .map_err(invalid)
    }

    /// Construct an implementation identity from its declaration position.
    pub fn implementation_id(&self, index: usize) -> Result<DefinitionId, DeclarationError> {
        let occurrence = u32::try_from(index)
            .map_err(|_| DeclarationError("too many native implementations".into()))?;
        DefinitionId::root(self.identity.clone())
            .and_then(|root| root.child(DefinitionKind::Impl, "", occurrence))
            .map_err(invalid)
    }

    pub fn method_id(owner: &DefinitionId, name: &str) -> Result<DefinitionId, DeclarationError> {
        owner
            .child(DefinitionKind::Method, name, 0)
            .map_err(invalid)
    }

    pub fn variant_id(owner: &DefinitionId, name: &str) -> Result<DefinitionId, DeclarationError> {
        owner
            .child(DefinitionKind::Variant, name, 0)
            .map_err(invalid)
    }
}
