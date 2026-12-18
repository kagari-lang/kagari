//! Aggregate templates bind only their declaration's own type parameters.
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};

use crate::layout::{EnumLayout, StructLayout, definition::FieldProof};
use kagari_types::ty::{
    GenericParam, Ty,
    substitution::{TypeSubstitution, TypeTransformError},
    validation::types_in_scope,
};
use std::borrow::Cow;

fn parameters(owner: &DefinitionId, arguments: &[Ty]) -> Option<Vec<GenericParam>> {
    if arguments.iter().all(Ty::is_concrete) {
        return Some(vec![]);
    }
    arguments
        .iter()
        .enumerate()
        .map(|(position, ty)| {
            let parameter = GenericParam {
                owner: owner.into(),
                position,
            };
            (parameter.as_type() == *ty).then_some(parameter)
        })
        .collect()
}

fn accepts(owner: &DefinitionId, template: &[Ty], arguments: &[Ty]) -> bool {
    template == arguments
        || (template.len() == arguments.len()
            && parameters(owner, template).is_some_and(|parameters| !parameters.is_empty()))
}

impl StructLayout {
    pub fn accepts(&self, arguments: &[Ty]) -> bool {
        accepts(&self.declaration, &self.arguments, arguments)
    }

    pub fn apply<'a>(
        &'a self,
        arguments: &[Ty],
        cancel: &CancellationToken,
    ) -> Option<Cow<'a, Self>> {
        if self.arguments == arguments {
            return Some(Cow::Borrowed(self));
        }
        if !self.accepts(arguments) {
            return None;
        }
        let substitution = TypeSubstitution::for_owner(&self.declaration, arguments);
        let mut applied = self.clone();
        applied.arguments = arguments.to_vec();
        for field in &mut applied.fields {
            field.ty = substitution.apply(&field.ty, cancel).ok()?;
        }
        Some(Cow::Owned(applied))
    }
}

impl EnumLayout {
    pub fn accepts(&self, arguments: &[Ty]) -> bool {
        accepts(&self.declaration, &self.arguments, arguments)
    }

    // A cold template can retain projections. Substitution alone cannot
    // manufacture an executable layout. Its closed payloads also need the
    // linked declaration check in the importing scope.
    pub(super) fn matches_application(
        &self,
        actual: &Self,
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        if self.arguments == actual.arguments {
            return Ok(self == actual);
        }
        if self.declaration != actual.declaration
            || !self.accepts(&actual.arguments)
            || self.variants.len() != actual.variants.len()
            || !actual.arguments.iter().all(Ty::is_concrete)
        {
            return Ok(false);
        }
        let substitution = TypeSubstitution::for_owner(&self.declaration, &actual.arguments);
        for (template, variant) in self.variants.iter().zip(&actual.variants) {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if template.declaration != variant.declaration
                || template.shape != variant.shape
                || template.payload.len() != variant.payload.len()
            {
                return Ok(false);
            }
            for (ty, value) in template.payload.iter().zip(&variant.payload) {
                let expected = substitution.apply(ty, cancel)?;
                if !FieldProof::Local.matches(&expected, value, true, cancel)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

impl StructLayout {
    pub fn types_valid(&self, cancel: &CancellationToken) -> bool {
        parameters(&self.declaration, &self.arguments).is_some_and(|parameters| {
            types_in_scope(
                self.arguments
                    .iter()
                    .chain(self.fields.iter().map(|field| &field.ty)),
                &parameters,
                cancel,
            )
        })
    }
}

impl EnumLayout {
    pub fn types_valid(&self, cancel: &CancellationToken) -> bool {
        parameters(&self.declaration, &self.arguments).is_some_and(|parameters| {
            types_in_scope(
                self.arguments
                    .iter()
                    .chain(self.variants.iter().flat_map(|variant| &variant.payload)),
                &parameters,
                cancel,
            )
        })
    }
}
