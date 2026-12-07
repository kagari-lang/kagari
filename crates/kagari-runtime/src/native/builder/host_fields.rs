//! Host field registration selects an existing local schema member.
use crate::{
    error::RuntimeError,
    host::fields::HostFieldBinding,
    native::{binding::NativeResult, builder::ModuleBuilder, types::TypeRef},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::{TypeDeclaration, host::HostFieldRef};

impl ModuleBuilder {
    /// Declare a binding slot for a readable field of a local Host root type.
    /// The field's type, visibility and writability remain owned by its schema.
    /// Rejects foreign or mismatched owners, unknown fields and duplicate slots.
    pub fn define_host_field(&mut self, owner: TypeRef, name: &str) -> NativeResult<HostFieldRef> {
        let schema = self.local_host_schema(&owner.id)?;
        if &schema.definition != owner.declaration.as_ref() {
            return Err(conflict("Host field owner differs from its local schema"));
        }
        let field = owner
            .id
            .child(DefinitionKind::Field, name, 0)
            .map_err(conflict)?;
        let reference = HostFieldRef::new(field).map_err(conflict)?;
        if !reference
            .resolve(&schema)
            .map_err(conflict)?
            .host_policy
            .is_some_and(|policy| policy.readable)
        {
            return Err(conflict("Host field is not declared readable"));
        }
        if self.declaration.host_fields.contains(&reference) {
            return Err(conflict("duplicate Host field declaration"));
        }
        self.declaration.host_fields.push(reference.clone());
        Ok(reference)
    }

    /// Bind a getter and, exactly for mutable fields, a prepared setter.
    /// The slot must be declared locally and may only be bound once.
    pub fn bind_host_field(
        &mut self,
        field: &HostFieldRef,
        binding: HostFieldBinding,
    ) -> NativeResult<()> {
        if !self.declaration.host_fields.contains(field) {
            return Err(conflict("Host field is not declared by this module"));
        }
        if self.host_field_bindings.contains_key(field) {
            return Err(conflict("duplicate Host field binding"));
        }
        let owner = self.local_host_schema(field.owner())?;
        binding
            .check_schema(field.resolve(&owner).map_err(conflict)?)
            .map_err(conflict)?;
        self.host_field_bindings.insert(field.clone(), binding);
        Ok(())
    }

    fn local_host_schema(&self, id: &DefinitionId) -> NativeResult<TypeDeclaration> {
        let definition = self
            .declaration
            .types
            .iter()
            .find(|ty| {
                id.module() == &self.declaration.identity
                    && id.kind() == Some(ty.kind.definition_kind())
                    && id.name() == Some(ty.name.as_str())
            })
            .ok_or_else(|| conflict("Host field requires a local owner"))?;
        Ok(TypeDeclaration {
            declaration: id.clone(),
            definition: definition.clone(),
        })
    }
}

fn conflict(cause: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(cause.to_string())
}
