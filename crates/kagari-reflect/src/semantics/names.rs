//! Module lookup and canonical identities from the checked frontend snapshot.

use super::{QueryError, Signatures};
use crate::{
    Module,
    declaration::{AssociatedConst, AssociatedType, Declaration, Field, Variant},
    syntax::Parameter,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::{
    hir::item::Item,
    imports::{NamespaceId, ResolvedTarget, catalog::LookupResult},
};
use kagari_sema::{
    analysis::error::AnalysisError,
    declarations::{Declaration as SemanticDeclaration, DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
};
use kagari_types::names::NameNamespace;

/// A lookup in the caller's module scope. Aliases and re-exports lead to
/// their canonical declarations. A unit struct can bind in both namespaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup<'a> {
    Definition(&'a DefinitionId),
    /// The value role of a unit struct, sharing its type's identity.
    UnitConstructor(&'a DefinitionId),
    /// A module or installed namespace prefix.
    Module(&'a ModuleIdentity),
    Missing,
    /// A binding exists but did not resolve to a target.
    Unresolved,
    Ambiguous,
    Inaccessible,
    /// An intermediate path component has no member namespace.
    NotNamespace,
}

impl<'a> Signatures<'a> {
    fn identities(
        self,
        module: Module<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a Declarations, QueryError<'a>> {
        self.check(module)?;
        Ok(module.view.signature_declarations(cancel)?)
    }

    /// The canonical identity of an authored item, including methods and
    /// anonymous implementation blocks. A type alias has its own identity.
    pub fn definition(
        self,
        declaration: Declaration<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a DefinitionId, QueryError<'a>> {
        let ids = self.identities(declaration.module, cancel)?;
        let missing = || QueryError::Unavailable(declaration.span());
        let name = match declaration.item {
            Item::TypeAlias(id) => ResolvedName::TypeAlias(id),
            Item::NativeType(id) => ResolvedName::NativeType(id),
            Item::Function(id) => ResolvedName::Function(id),
            Item::Const(id) => ResolvedName::Const(id),
            Item::Static(id) => ResolvedName::Static(id),
            Item::Module(id) => ResolvedName::Module(id),
            Item::Struct(id) => ResolvedName::Struct(id),
            Item::Enum(id) => ResolvedName::Enum(id),
            Item::Trait(id) => ResolvedName::Trait(id),
            Item::Impl(id) => return ids.impl_identity(id).ok_or_else(missing),
        };
        ids.definition(name).ok_or_else(missing)
    }

    /// The field's identity under its declaring script or provider type.
    pub fn field_definition(
        self,
        field: Field<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a DefinitionId, QueryError<'a>> {
        self.identities(field.owner.module, cancel)?
            .field(field.field.id)
            .and_then(member_id)
            .ok_or_else(|| QueryError::Unavailable(field.span()))
    }

    /// The variant's identity under its declaring enum.
    pub fn variant_definition(
        self,
        variant: Variant<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a DefinitionId, QueryError<'a>> {
        self.identities(variant.owner.module, cancel)?
            .variant(variant.variant.id)
            .and_then(member_id)
            .ok_or_else(|| QueryError::Unavailable(variant.span()))
    }

    /// The definition under a trait or implementation, independent of the
    /// name or identity of any type supplied as its value.
    pub fn associated_type_definition(
        self,
        member: AssociatedType<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a DefinitionId, QueryError<'a>> {
        self.identities(member.attributes().module(), cancel)?
            .associated_type(member.member.name_ref)
            .and_then(member_id)
            .ok_or_else(|| QueryError::Unavailable(member.span()))
    }

    /// The associated constant declaration, including required members
    /// without a written initializer.
    pub fn associated_const_definition(
        self,
        member: AssociatedConst<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a DefinitionId, QueryError<'a>> {
        self.identities(member.attributes().module(), cancel)?
            .associated_const(member.member.name_ref)
            .and_then(member_id)
            .ok_or_else(|| QueryError::Unavailable(member.span()))
    }

    /// A generic parameter's declaration. Its `DeclarationId::GenericParameter`
    /// stores the declaring owner and owner-local ordinal, even under shadowing.
    pub fn binder(
        self,
        parameter: Parameter<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a SemanticDeclaration, QueryError<'a>> {
        self.identities(parameter.module, cancel)?
            .generic_parameter(parameter.id)
            .ok_or_else(|| QueryError::Unavailable(parameter.span()))
    }

    /// Look up a module-scope path such as `crate::api::Row` with the
    /// caller's visibility and import precedence. This does not search
    /// lexical bindings, generic parameters or methods.
    pub fn lookup(
        self,
        module: Module<'a>,
        path: &str,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<Lookup<'a>, QueryError<'a>> {
        self.check(module)?;
        // An unqualified local hit can complete without traversing a segment.
        cancel.check().map_err(AnalysisError::from)?;
        // The catalog skips empty suffix components during traversal. Never
        // let a malformed tool path accidentally select a shorter name.
        if path.split("::").any(str::is_empty) {
            return Ok(Lookup::Missing);
        }
        let names = module.view.names();
        let result = names
            .catalog
            .lookup_name(&names.items, path, namespace, cancel)
            .map_err(AnalysisError::from)?;
        let definition = |source| {
            names
                .catalog
                .source_definition(&source)
                .ok_or(QueryError::ForeignSnapshot)
        };
        Ok(match result {
            LookupResult::Found(hit) => match hit.target {
                ResolvedTarget::Source(source)
                | ResolvedTarget::Namespace(NamespaceId::Associated(source)) => {
                    Lookup::Definition(definition(source)?)
                }
                ResolvedTarget::UnitConstructor(source) => {
                    Lookup::UnitConstructor(definition(source)?)
                }
                ResolvedTarget::Namespace(id) => Lookup::Module(
                    names
                        .catalog
                        .module_for_namespace(&id)
                        .ok_or(QueryError::ForeignSnapshot)?,
                ),
            },
            LookupResult::Missing => Lookup::Missing,
            LookupResult::Unresolved => Lookup::Unresolved,
            LookupResult::Ambiguous(_) => Lookup::Ambiguous,
            LookupResult::Inaccessible(_) => Lookup::Inaccessible,
            LookupResult::NotNamespace => Lookup::NotNamespace,
            LookupResult::StaleSource => return Err(QueryError::ForeignSnapshot),
        })
    }
}

fn member_id(declaration: &SemanticDeclaration) -> Option<&DefinitionId> {
    match &declaration.id {
        DeclarationId::Definition(id) => Some(id),
        _ => None,
    }
}
