//! Selected declaration identity and its possible caller scope.

use crate::ide::highlight::occurrences::{Occurrences, Site, Symbol};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{BindingOrigin, ImportKind};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::ProjectView,
    declarations::{Declaration, DeclarationId},
};
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
};
use kagari_types::{names::NameNamespace, visibility::Visibility};

pub(super) enum Scope {
    Local(FileId),
    Visible {
        owner: ModuleIdentity,
        visibility: Visibility,
    },
}

impl Scope {
    pub(super) fn allows(&self, accessor: &ModuleIdentity, file: FileId) -> bool {
        match self {
            Self::Local(owner) => file == *owner,
            Self::Visible { owner, visibility } => visibility.allows(owner, accessor),
        }
    }
}

pub(super) struct Target {
    pub(super) symbol: Symbol,
    pub(super) name: String,
    pub(super) scope: Scope,
    pub(super) origin: Option<FileSpan>,
    pub(super) alias: Option<FileSpan>,
    pub(super) ambiguous_alias: bool,
    pub(super) selected: Span,
}

impl Target {
    pub(super) fn at(
        view: &ProjectView,
        document: &SourceFile,
        sites: &Occurrences,
        site: &Site,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AnalysisError> {
        let (name, origin, scope) = match &site.symbol {
            Symbol::Declaration(id @ DeclarationId::Definition(definition)) => {
                let Some(name) = definition.name() else {
                    return Ok(None);
                };
                let owner = definition.module();
                let declaration = declaration(view, id, owner, cancel)?;
                let scope = if matches!(
                    definition.parent().and_then(DefinitionId::kind),
                    Some(
                        DefinitionKind::Function
                            | DefinitionKind::Method
                            | DefinitionKind::Const
                            | DefinitionKind::Static
                    )
                ) {
                    Scope::Local(document.id())
                } else {
                    Scope::Visible {
                        owner: owner.clone(),
                        visibility: definition_visibility(view, definition),
                    }
                };
                (name.to_owned(), declaration.map(|decl| decl.origin), scope)
            }
            Symbol::Declaration(id @ DeclarationId::GenericParameter { owner, .. }) => {
                let Some(declaration) = declaration(view, id, owner.module(), cancel)? else {
                    return Ok(None);
                };
                (
                    declaration.name.clone(),
                    Some(declaration.origin),
                    Scope::Local(declaration.origin.file),
                )
            }
            Symbol::Declaration(DeclarationId::Binding(_)) => {
                let Some(syntax) = sites
                    .sites()
                    .find(|candidate| candidate.declaration && candidate.symbol == site.symbol)
                else {
                    return Ok(None);
                };
                let Some(name) = super::spelling(document, syntax.span) else {
                    return Ok(None);
                };
                (
                    name.to_owned(),
                    Some(super::physical_span(document, syntax.span)),
                    Scope::Local(document.id()),
                )
            }
            Symbol::Namespace(identity) => {
                let Some(target) = Self::module(view, identity, site.span) else {
                    return Ok(None);
                };
                return Ok(Some(Self {
                    alias: site.alias,
                    ambiguous_alias: site.ambiguous_alias,
                    ..target
                }));
            }
        };
        Ok(Some(Self {
            symbol: site.symbol.clone(),
            name,
            scope,
            origin,
            alias: site.alias,
            ambiguous_alias: site.ambiguous_alias,
            selected: site.span,
        }))
    }

    pub(super) fn module(
        view: &ProjectView,
        identity: &ModuleIdentity,
        selected: Span,
    ) -> Option<Self> {
        let name = identity.segments().next_back()?.to_owned();
        let parent = identity.parent()?;
        let module = view.module_by_identity(&parent)?;
        let declaration = module.declarations().iter().find(|decl| {
            decl.name == name && matches!(&decl.id, DeclarationId::Definition(def) if def.kind() == Some(DefinitionKind::Module))
        })?;
        let DeclarationId::Definition(definition) = &declaration.id else {
            return None;
        };
        Some(Self {
            symbol: Symbol::Namespace(identity.clone()),
            name: name.to_owned(),
            origin: Some(declaration.origin),
            scope: Scope::Visible {
                owner: parent,
                visibility: definition_visibility(view, definition),
            },
            alias: None,
            ambiguous_alias: false,
            selected,
        })
    }

    pub(super) fn agrees(&self, other: &Self) -> bool {
        self.same_declaration(other)
            && self.alias == other.alias
            && self.ambiguous_alias == other.ambiguous_alias
            && self.selected == other.selected
    }

    pub(super) fn same_declaration(&self, other: &Self) -> bool {
        self.origin == other.origin
            && ((self.symbol.is_binding() && other.symbol.is_binding())
                || self.symbol == other.symbol)
    }

    /// Local IDs belong to a particular analysis. Map the physical declaration
    /// to this consumer once, then compare its ID directly at every use.
    pub(super) fn symbol_in<'a>(
        &'a self,
        sites: &'a Occurrences,
        document: &SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Option<&'a Symbol>, Cancelled> {
        if !self.symbol.is_binding() {
            return Ok(Some(&self.symbol));
        }
        for site in sites.sites() {
            cancel.check()?;
            if site.declaration
                && site.symbol.is_binding()
                && self.origin == Some(super::physical_span(document, site.span))
            {
                return Ok(Some(&site.symbol));
            }
        }
        Ok(None)
    }

    pub(super) fn owner(&self) -> Option<&ModuleIdentity> {
        match &self.symbol {
            Symbol::Namespace(module) => Some(module),
            Symbol::Declaration(
                DeclarationId::Definition(id) | DeclarationId::GenericParameter { owner: id, .. },
            ) => Some(id.module()),
            Symbol::Declaration(DeclarationId::Binding(_)) => None,
        }
    }

    /// A shared file can be a private module of more than one package.
    /// Determine visibility within the consumer that will check the edit.
    pub(super) fn alias_scope(
        &self,
        view: &ProjectView,
        cancel: &CancellationToken,
    ) -> Result<Option<Scope>, AnalysisError> {
        let Some(alias) = self.alias else {
            return Ok(None);
        };
        for module in view.modules_for_files([alias.file], cancel)? {
            for directive in &module.names().imports.directives {
                cancel.check()?;
                if directive.span == Some(alias)
                    && matches!(directive.kind, ImportKind::Named { alias: Some(_) })
                {
                    return Ok(Some(Scope::Visible {
                        owner: module.identity().clone(),
                        visibility: directive.visibility,
                    }));
                }
            }
        }
        Ok(None)
    }
}

fn declaration<'a>(
    view: &'a ProjectView,
    id: &DeclarationId,
    owner: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<Option<&'a Declaration>, AnalysisError> {
    if let Some(declaration) = view.declaration(id) {
        return Ok(Some(declaration));
    }
    Ok(match view.module_by_identity(owner) {
        Some(module) => module.signature_declarations(cancel)?.get(id),
        None => None,
    })
}

fn definition_visibility(view: &ProjectView, definition: &DefinitionId) -> Visibility {
    let Some(module) = view.module_by_identity(definition.module()) else {
        return Visibility::Public;
    };
    let names = module.names();
    let mut root = definition;
    while let Some(parent) = root.parent().filter(|parent| !parent.is_root()) {
        root = parent;
    }
    let Some(name) = root.name() else {
        return Visibility::Public;
    };
    for namespace in NameNamespace::ALL {
        let Some(entry) = names.imports.scope.entry(name, namespace) else {
            continue;
        };
        for candidate in &entry.strong {
            let matches = match candidate.origin {
                BindingOrigin::Declaration(reference) => {
                    names.catalog.source_definition(&reference) == Some(root)
                }
                BindingOrigin::ModuleDeclaration { .. } => {
                    root.kind() == Some(DefinitionKind::Module)
                }
                _ => false,
            };
            if matches {
                return candidate.visibility;
            }
        }
    }
    Visibility::Public
}
