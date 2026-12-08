//! Match written selectors within one local lowering, without resolving names or types.

use super::{BindingError, NativeTarget};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::hir::{ids::FunctionId, item::Item};
use kagari_sema::db::ModuleView;
#[cfg(test)]
use kagari_sema::resolver::resolved::ResolvedName;
use kagari_syntax::{
    ast::{borrow::Ast, item::ImplBlock, views::ItemView, visit::NodeRef},
    lexer::lex,
    token::TokenKind,
};
use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum OwnedTarget {
    Function(String),
    #[cfg(test)]
    TraitDefault {
        trait_name: String,
        method: String,
    },
    ImplMethod {
        header: Vec<String>,
        method: String,
    },
}

pub(super) struct SelectedTarget {
    pub(super) function: FunctionId,
    pub(super) parent: DefinitionId,
}

impl OwnedTarget {
    pub(super) fn new(target: NativeTarget<'_>) -> Result<Self, BindingError> {
        Ok(match target {
            NativeTarget::Function { name } => Self::Function(name.to_owned()),
            #[cfg(test)]
            NativeTarget::TraitDefault { trait_name, method } => Self::TraitDefault {
                trait_name: trait_name.to_owned(),
                method: method.to_owned(),
            },
            NativeTarget::ImplMethod { header, method } => {
                let tokens = lex(header);
                let tokens = tokens
                    .iter()
                    .filter(|token| !token.kind.is_trivia() && token.kind != TokenKind::Eof);
                if !tokens
                    .clone()
                    .next()
                    .is_some_and(|token| token.kind == TokenKind::ImplKw)
                    || tokens.clone().any(|token| token.kind == TokenKind::Unknown)
                {
                    return Err(BindingError::InvalidImplHeader(header.to_owned()));
                }
                Self::ImplMethod {
                    header: tokens
                        .map(|token| header[token.span.start..token.span.end].to_owned())
                        .collect(),
                    method: method.to_owned(),
                }
            }
        })
    }

    pub(super) fn select(
        &self,
        file: ModuleView<'_>,
        cancel: &CancellationToken,
    ) -> Result<SelectedTarget, BindingError> {
        let module = &file.lowered().module;
        let owner = file.source().module_identity();
        let declarations = file.signature_declarations(cancel)?;
        let invalid = || self.invalid_signature(owner);
        match self {
            Self::Function(name) => {
                let function = self.unique(
                    owner,
                    module.headers.items.iter().filter_map(|item| match *item {
                        Item::Function(id)
                            if module.headers.functions[id.index()].name == *name =>
                        {
                            Some(id)
                        }
                        _ => None,
                    }),
                )?;
                Ok(SelectedTarget {
                    function,
                    parent: declarations.root().ok_or_else(invalid)?.clone(),
                })
            }
            #[cfg(test)]
            Self::TraitDefault { trait_name, method } => {
                let trait_ = self.unique(
                    owner,
                    module
                        .headers
                        .traits
                        .iter()
                        .filter(|item| item.name == *trait_name),
                )?;
                let method = self.unique(
                    owner,
                    trait_.methods.iter().filter(|item| item.name == *method),
                )?;
                Ok(SelectedTarget {
                    function: method.function,
                    parent: declarations
                        .definition(ResolvedName::Trait(trait_.id))
                        .ok_or_else(invalid)?
                        .clone(),
                })
            }
            Self::ImplMethod { header, method } => {
                let syntax = file.syntax();
                let mut matched = None;
                for item in syntax.items() {
                    cancel.check()?;
                    let ItemView::ImplBlock(block) = item else {
                        continue;
                    };
                    if matches_header(block, header) && matched.replace(block.body_span()).is_some()
                    {
                        return Err(self.ambiguous(owner));
                    }
                }
                let span = matched.ok_or_else(|| self.missing(owner))?;
                // Pair syntax and HIR by exact origin, not by parser/lowerer order.
                let impl_ = module
                    .headers
                    .impls
                    .iter()
                    .find(|item| module.item_site(Item::Impl(item.id)).full == span)
                    .ok_or_else(invalid)?;
                let method = self.unique(
                    owner,
                    impl_.methods.iter().filter(|item| item.name == *method),
                )?;
                Ok(SelectedTarget {
                    function: method.function,
                    parent: declarations
                        .impl_identity(impl_.id)
                        .ok_or_else(invalid)?
                        .clone(),
                })
            }
        }
    }

    fn unique<T>(
        &self,
        owner: &ModuleIdentity,
        mut matches: impl Iterator<Item = T>,
    ) -> Result<T, BindingError> {
        let found = matches.next().ok_or_else(|| self.missing(owner))?;
        if matches.next().is_some() {
            return Err(self.ambiguous(owner));
        }
        Ok(found)
    }

    fn missing(&self, owner: &ModuleIdentity) -> BindingError {
        BindingError::MissingTarget {
            module: owner.clone(),
            target: self.to_string(),
        }
    }

    fn ambiguous(&self, owner: &ModuleIdentity) -> BindingError {
        BindingError::AmbiguousTarget {
            module: owner.clone(),
            target: self.to_string(),
        }
    }

    pub(super) fn invalid_signature(&self, owner: &ModuleIdentity) -> BindingError {
        BindingError::InvalidSignature {
            module: owner.clone(),
            target: self.to_string(),
        }
    }
}

fn matches_header(block: Ast<'_, ImplBlock>, header: &[String]) -> bool {
    let Some(receiver) = block.target_type() else {
        return false;
    };
    let end = block
        .where_clause()
        .map_or_else(|| receiver.body_span().end, |clause| clause.body_span().end);
    let start = block
        .attributes()
        .last()
        .map_or(block.body_span().start, |attr| attr.body_span().end);
    NodeRef::ImplBlock(block)
        .tokens()
        .skip_while(|token| token.span().start < start)
        .take_while(|token| token.span().start < end)
        .filter(|token| !token.lexical_kind().is_trivia())
        .map(|token| token.text())
        .eq(header.iter().map(String::as_str))
}

impl fmt::Display for OwnedTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Function(name) => write!(formatter, "function `{name}`"),
            #[cfg(test)]
            Self::TraitDefault { trait_name, method } => {
                write!(formatter, "trait default `{trait_name}::{method}`")
            }
            Self::ImplMethod { header, method } => {
                write!(formatter, "method `{method}` of `{}`", header.join(" "))
            }
        }
    }
}
