//! Prepared ordinary enum constructors with scoped, retained payload conversion.
mod binding;
use crate::{
    Runtime,
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    module::{EnumVariantRef, ExecutableModule, retention::ProgramLease},
    native::{
        binding::NativeResult,
        conversion::{
            arguments::{IntoKagariArguments, PreparedArguments},
            context::ConversionContext,
        },
        typed::NativeContext,
        value_handle::ScriptValue,
    },
};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId as DeclarationName};
use std::{marker::PhantomData, sync::Arc};

#[derive(Debug, Clone)]
pub struct EnumType(Arc<TypeRecord>);

#[derive(Debug)]
struct TypeRecord {
    owner: ExecutableModule,
    argument: TypeArgument,
    _program: ProgramLease,
}

#[derive(Debug, Clone)]
pub struct EnumMember {
    enum_type: EnumType,
    layout: EnumVariantRef,
}

/// The Rust tuple contains one element per declared payload field. An empty
/// variant uses `()`; a single unit payload uses `((),)`.
#[derive(Debug)]
pub struct EnumVariant<A> {
    record: Arc<VariantRecord>,
    mapping: PhantomData<fn(A)>,
}

#[derive(Debug)]
struct VariantRecord {
    member: EnumMember,
    payload: Vec<TypeArgument>,
}

impl<A> Clone for EnumVariant<A> {
    fn clone(&self) -> Self {
        Self {
            record: self.record.clone(),
            mapping: PhantomData,
        }
    }
}

impl EnumType {
    pub fn type_argument(&self) -> &TypeArgument {
        &self.0.argument
    }

    pub fn owner(&self) -> &ExecutableModule {
        &self.0.owner
    }

    pub fn variant(&self, runtime: &Runtime, name: &str) -> NativeResult<EnumMember> {
        runtime.validate_executable_module(self.owner())?;
        let layout = runtime.declared_enum_variant(self.owner(), self.type_argument(), name)?;
        Ok(EnumMember {
            enum_type: self.clone(),
            layout,
        })
    }

    /// Resolve an exact variant name against the retained installed identity scope.
    pub fn variant_declaration(
        &self,
        runtime: &Runtime,
        declaration: &DeclarationName,
    ) -> NativeResult<EnumMember> {
        let name = declaration
            .name()
            .filter(|_| declaration.kind() == Some(DefinitionKind::Variant))
            .ok_or_else(|| RuntimeError::module_validation("enum variant declaration"))?;
        let member = self.variant(runtime, name)?;
        if member.layout.module().definitions().lookup(declaration)
            != Some(member.layout.variant().declaration)
        {
            return Err(RuntimeError::module_validation(
                "variant belongs to another enum",
            ));
        }
        Ok(member)
    }
}

impl<A: IntoKagariArguments> EnumVariant<A> {
    /// Complete conversion and validation before publishing the enum object.
    /// The result retains its exact nominal type and every reachable payload.
    pub fn create(&self, cx: &mut NativeContext<'_>, payload: A) -> NativeResult<ScriptValue> {
        let record = &self.record;
        let ty = &record.member.enum_type;
        let runtime = cx.runtime_mut();
        runtime.resources().ensure_execution_allowed()?;
        runtime.validate_executable_module(ty.owner())?;
        runtime.resources().poll_execution()?;
        let mut conversion = ConversionContext::new(runtime, ty.owner())?;
        let mapping = PreparedArguments::<A>::from_binding(&conversion, &record.payload);
        let values = mapping.encode(&mut conversion, payload)?;
        let value = conversion.allocate_enum_pack(record.member.layout.clone(), values)?;
        let result = conversion.decode_prepared(ty.type_argument(), &value)?;
        conversion.runtime_mut().gc_safepoint()?;
        Ok(result)
    }
}
