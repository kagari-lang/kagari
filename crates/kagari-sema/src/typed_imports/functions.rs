//! Imported call contracts are projections of independently checked signatures.

use crate::{
    aggregates::InherentMethodSignature, db::signatures::SignedModule, declarations::Declaration,
    resolver::resolved::ResolvedName, semantic::signatures::TypedFunction,
};
use kagari_hir::{
    collections::HashMap,
    imports::{SourceDeclRef, SourceItem},
};
use std::collections::BTreeMap;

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

impl ImportedFunctions {
    /// Projects contracts for accessible sources from the matching signed project.
    pub(crate) fn bindings(
        modules: &BTreeMap<FileId, SignedModule>,
        sources: impl Iterator<Item = SourceDeclRef>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut result = Self::default();
        for source in sources {
            cancel.check()?;
            if let Some(function) = Self::resolve(modules, &source) {
                result
                    .functions
                    .insert(function.declaration.clone(), function);
            }
        }
        Ok(result)
    }

    fn resolve(
        modules: &BTreeMap<FileId, SignedModule>,
        target: &SourceDeclRef,
    ) -> Option<ImportedFunction> {
        let SourceItem::Function(function) = target.item else {
            return None;
        };
        let module = modules.get(&target.unit.file)?;
        let declaration = module
            .declarations
            .definition(ResolvedName::Function(function))?;
        // Associated namespaces also enumerate inherent methods. Their checked
        // contracts live in the aggregate catalog, even when imported by name.
        if declaration.kind() == Some(DefinitionKind::Method) {
            return None;
        }
        // Signature checking emits one row per HIR function in header order.
        let signature = module
            .signatures
            .facts
            .functions()
            .get(function.index())
            .filter(|signature| signature.id == function)?;
        Some(ImportedFunction {
            id: *target,
            declaration: declaration.clone(),
            site: module
                .declarations
                .target(ResolvedName::Function(function))
                .expect("function declaration")
                .clone(),
            signature: signature.clone(),
        })
    }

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
