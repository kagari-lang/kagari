//! Trait implementations declared in a module, including built-in derives.
//! Listing a generic header does not prove that it applies to a receiver.

use crate::{
    Module,
    declaration::Declaration,
    semantics::{QueryError, Signatures},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_hir::{hir::item::Item, imports::SourceItem};
use kagari_sema::{
    aggregates::{
        AggregateCatalog, implementations::ImplementationSignature, traits::MethodDefault,
    },
    analysis::error::AnalysisError,
};
use kagari_source::identity::FileSpan;
use kagari_types::language::Protocol;

/// A checked trait application, its receiver pattern and its source module.
#[derive(Clone, Copy, Debug)]
pub struct Implementation<'a> {
    module: Module<'a>,
    signature: &'a ImplementationSignature,
    catalog: &'a AggregateCatalog,
}

/// A written `impl` or the request that produced one generated implementation.
/// For `#[derive(Debug, Hash)]`, each site covers just its protocol name.
#[derive(Clone, Copy, Debug)]
pub enum Origin<'a> {
    Written(Declaration<'a>),
    Derived {
        owner: Declaration<'a>,
        protocol: Protocol,
        site: FileSpan,
    },
}

/// A trait method and its impl-owned target. An override of a default
/// method has `default: None`, as does a generated implementation.
#[derive(Clone, Copy, Debug)]
pub struct SelectedMethod<'a> {
    pub slot: &'a DefinitionId,
    pub target: &'a DefinitionId,
    pub default: Option<MethodDefault>,
}

impl<'a> Signatures<'a> {
    /// Visit the module's checked trait implementations in catalog order.
    /// Inherent implementations remain available via [`Module::declarations`].
    /// Poll cancellation between entries during long traversals.
    pub fn implementations(
        self,
        module: Module<'a>,
        cancel: &CancellationToken,
    ) -> Result<impl ExactSizeIterator<Item = Implementation<'a>> + use<'a>, QueryError<'a>> {
        self.check(module)?;
        let catalog = self.project.aggregates(cancel)?;
        let scope = catalog.scope(cancel).map_err(AnalysisError::from)?;
        Ok(scope
            .implementations_in(module.identity())
            .iter()
            .map(move |signature| Implementation {
                module,
                signature,
                catalog,
            }))
    }
}

impl<'a> Implementation<'a> {
    /// The original symbolic signature, including binders, constraints and
    /// associated type definitions. Its method map excludes omitted defaults.
    pub fn signature(self) -> &'a ImplementationSignature {
        self.signature
    }

    /// Link the catalog row to its declaration or the exact derive argument.
    pub fn origin(self) -> Origin<'a> {
        let declarations = self.module.view.declarations();
        let id = &self.signature.id;
        if let Some(item) = declarations.impl_target(id) {
            return Origin::Written(self.module.declaration(Item::Impl(item)));
        }
        let request = declarations
            .derived_impl(id)
            .expect("checked derive request");
        let owner = match request.owner {
            SourceItem::Struct(id) => Item::Struct(id),
            SourceItem::Enum(id) => Item::Enum(id),
            _ => unreachable!("validated derive target"),
        };
        Origin::Derived {
            owner: self.module.declaration(owner),
            protocol: request.protocol,
            site: self.module.location(request.site),
        }
    }

    /// Visit selected targets in trait slot order, including Script and
    /// Native defaults. No method body or caller-provided type is inspected.
    pub fn methods(
        self,
        cancel: &CancellationToken,
    ) -> Result<Vec<SelectedMethod<'a>>, QueryError<'a>> {
        let scope = self.catalog.scope(cancel).map_err(AnalysisError::from)?;
        let contract = scope
            .trait_(&self.signature.trait_type.declaration)
            .ok_or_else(|| {
                QueryError::Unavailable(match self.origin() {
                    Origin::Written(item) => item.span(),
                    Origin::Derived { site, .. } => site,
                })
            })?;
        contract
            .methods
            .iter()
            .map(|method| {
                cancel.check().map_err(AnalysisError::from)?;
                let slot = &method.id;
                let target = scope
                    .implementation_method_target(self.signature, slot)
                    .ok_or(QueryError::Unavailable(method.declaration.origin))?;
                let default = method
                    .default
                    .filter(|_| !self.signature.methods.contains_key(slot));
                Ok(SelectedMethod {
                    slot,
                    target,
                    default,
                })
            })
            .collect()
    }
}
