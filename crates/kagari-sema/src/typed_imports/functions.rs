//! Imported call contracts are projections of independently checked signatures.

use crate::{
    aggregates::InherentMethodSignature, db::signatures::SignedModule, declarations::Declaration,
    resolver::resolved::ResolvedName, semantic::signatures::TypedFunction,
};
use kagari_hir::{
    collections::HashMap,
    imports::scope::DeclarationNames,
    imports::{SourceDeclRef, SourceItem},
};

use {
    kagari_base::{
        cancellation::{CancellationToken, Cancelled},
        identity::{DefinitionKind, definition::DefinitionId},
    },
    kagari_source::identity::FileId,
};

/// A canonical foreign function target and a projection of its independently checked signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFunction {
    /// Qualified source declaration address, independent of aliases.
    pub id: SourceDeclRef,
    /// Portable or scoped semantic definition identity.
    pub declaration: DefinitionId,
    /// Declaration/navigation metadata at the original source site.
    pub site: Declaration,
    /// Callee signature facts; not a second inference of the callee body.
    pub signature: TypedFunction,
}

/// A source callable borrowed from either lexical import facts or the inherent method catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceFunction<'a> {
    /// Qualified source address in the defining lowering, independent of aliases.
    pub id: SourceDeclRef,
    /// Canonical semantic identity of the checked callable.
    pub declaration: &'a DefinitionId,
    /// Original declaration site in this snapshot.
    pub site: &'a Declaration,
    /// Declared contract, before substitutions at an individual call site.
    pub signature: &'a TypedFunction,
}

impl<'a> From<&'a ImportedFunction> for SourceFunction<'a> {
    fn from(function: &'a ImportedFunction) -> Self {
        Self {
            id: function.id,
            declaration: &function.declaration,
            site: &function.site,
            signature: &function.signature,
        }
    }
}

impl<'a> From<&'a InherentMethodSignature> for SourceFunction<'a> {
    fn from(method: &'a InherentMethodSignature) -> Self {
        Self {
            id: method.id,
            declaration: &method.declaration,
            site: &method.site,
            signature: &method.function,
        }
    }
}

/// Foreign non-method callable facts keyed by semantic definition identity.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedFunctions {
    functions: HashMap<DefinitionId, ImportedFunction>,
}

/// Borrowed prepared modules used to project checked signatures into importer environments.
pub(crate) struct FunctionCatalog<'a> {
    modules: HashMap<FileId, &'a SignedModule>,
}

impl<'a> FunctionCatalog<'a> {
    pub(crate) fn new(modules: impl IntoIterator<Item = &'a SignedModule>) -> Self {
        Self {
            modules: modules
                .into_iter()
                .map(|m| (m.lowered.source.id(), m))
                .collect(),
        }
    }

    /// Collects accessible reachable source functions and verifies complete source units before reading signatures.
    pub(crate) fn bindings(
        &self,
        names: &DeclarationNames,
        cancel: &CancellationToken,
    ) -> Result<ImportedFunctions, Cancelled> {
        let mut result = ImportedFunctions::default();
        for source in names.imports.foreign_sources() {
            cancel.check()?;
            if let Some(function) = self.resolve(&source, cancel)? {
                result
                    .functions
                    .insert(function.declaration.clone(), function);
            }
        }
        Ok(result)
    }

    fn resolve(
        &self,
        target: &SourceDeclRef,
        cancel: &CancellationToken,
    ) -> Result<Option<ImportedFunction>, Cancelled> {
        cancel.check()?;
        let Some(module) = self.modules.get(&target.unit.file) else {
            return Ok(None);
        };
        let SourceItem::Function(function) = target.item else {
            return Ok(None);
        };
        if !target
            .unit
            .matches(&module.lowered, &module.names.facts.catalog)
        {
            return Ok(None);
        }
        let Some(declaration) = module
            .declarations
            .definition(ResolvedName::Function(function))
        else {
            return Ok(None);
        };
        // Associated namespaces also enumerate inherent methods. Their checked
        // contracts live in the aggregate catalog, even when imported by name.
        if declaration.kind() == Some(DefinitionKind::Method) {
            return Ok(None);
        }
        // Signature checking emits a row for every HIR function in header order.
        let Some(signature) = module
            .signatures
            .facts
            .functions
            .get(function.index())
            .filter(|signature| signature.id == function)
        else {
            return Ok(None);
        };
        Ok(Some(ImportedFunction {
            id: *target,
            declaration: declaration.clone(),
            site: module
                .declarations
                .target(ResolvedName::Function(function))
                .expect("function declaration")
                .clone(),
            signature: signature.clone(),
        }))
    }
}

impl ImportedFunctions {
    /// Finds a projected foreign non-method callable by semantic definition identity.
    pub fn target(&self, id: &DefinitionId) -> Option<&ImportedFunction> {
        self.functions.get(id)
    }

    /// Finds a projected foreign non-method callable selected by lexical resolution.
    pub fn get(&self, name: &ResolvedName) -> Option<&ImportedFunction> {
        match name {
            ResolvedName::Definition(id) => self.functions.get(id),
            _ => None,
        }
    }
}
