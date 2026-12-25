//! Semantic styles for exact authored lexer spans, independent of the wire legend.

mod syntax;
#[cfg(test)]
mod tests;

use self::syntax::{headers, lexical};
use crate::ide::highlight::{
    OccurrenceKind,
    occurrences::{Occurrences, Symbol},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_source::{identity::FileId, source::SourceFile};
use kagari_syntax::{
    ast::visit::NodeRef,
    parser::{ParseOptions, parse},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

/// One color category before client capability mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Namespace,
    Type,
    Struct,
    Enum,
    EnumMember,
    Trait,
    TypeParameter,
    Function,
    Method,
    Parameter,
    Variable,
    Property,
    Keyword,
    Operator,
    String,
    Number,
    Comment,
}

/// A property that may accompany a token category.
#[derive(Debug, Clone, Copy)]
pub enum Modifier {
    Declaration,
    Definition,
    Readonly,
    Static,
    Async,
    Host,
    Native,
    /// The symbol is defined in a bundled source document.
    DefaultLibrary,
    /// This occurrence is the destination of a write.
    Modification,
    /// The binding, static or field was declared with `var`.
    Mutable,
}

/// A category and set of language properties before client capability mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub kind: Kind,
    modifiers: u16,
}

impl Style {
    fn new(kind: Kind) -> Self {
        Self { kind, modifiers: 0 }
    }

    fn with(mut self, modifier: Modifier, applies: bool) -> Self {
        if applies {
            self.modifiers |= 1 << modifier as u8;
        }
        self
    }

    pub fn has(self, modifier: Modifier) -> bool {
        self.modifiers & (1 << modifier as u8) != 0
    }

    fn as_use(mut self) -> Self {
        self.modifiers &= !((1 << Modifier::Declaration as u8) | (1 << Modifier::Definition as u8));
        self
    }
}

/// Semantic style of one physical lexer token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub span: Span,
    pub style: Style,
}

type SiteKey = (usize, usize);
type Styles = BTreeMap<SiteKey, Style>;

/// Collect exact, nonoverlapping physical tokens over a byte viewport. Semantic
/// context disagreements leave the syntax color in place. Recovered syntax
/// remains available even when a name has no checked meaning. An empty or
/// invalid UTF-8 viewport returns no tokens. The caller identifies installed
/// library sources by physical file ID, including profile-specific preludes.
pub fn classify(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    viewport: Span,
    bundled: impl Fn(FileId) -> bool,
    cancel: &CancellationToken,
) -> Result<Vec<Token>, AnalysisError> {
    cancel.check()?;
    if viewport.start >= viewport.end
        || !input.text().is_char_boundary(viewport.start)
        || !input.text().is_char_boundary(viewport.end)
    {
        return Ok(Vec::new());
    }
    let retained = views
        .iter()
        .filter_map(|view| view.module(input.id()))
        .find(|module| module.source().revision() == input.revision());
    let parsed = if let Some(module) = retained {
        module.syntax().physical_parse()
    } else {
        parse(input, ParseOptions::default(), cancel)?
    };
    let syntax = headers(NodeRef::from(parsed.module().body()), viewport, cancel)?;
    let own_library = bundled(input.origin_id());
    let mut common: Option<Styles> = None;
    for view in views {
        cancel.check()?;
        let semantic = resolved(view, input, viewport, &bundled, cancel)?;
        if let Some(common) = &mut common {
            common.retain(|key, style| {
                semantic.get(key).is_some_and(|other| {
                    style.modifiers &= other.modifiers;
                    style.kind == other.kind
                })
            });
        } else {
            common = Some(semantic);
        }
    }
    let common = common.unwrap_or_default();
    let mut result = Vec::new();
    for token in parsed.tokens() {
        cancel.check()?;
        let span = token.span();
        if !intersects(span, viewport) {
            continue;
        }
        let key = (span.start, span.end);
        let style = syntax
            .get(&key)
            .map(|style| {
                style.with(
                    Modifier::DefaultLibrary,
                    own_library && style.has(Modifier::Declaration),
                )
            })
            .or_else(|| common.get(&key).copied())
            .or_else(|| lexical(token));
        if let Some(style) = style {
            result.push(Token {
                style,
                span: Span::new(span.start.max(viewport.start), span.end.min(viewport.end)),
            });
        }
    }
    Ok(result)
}

fn intersects(span: Span, viewport: Span) -> bool {
    span.start < viewport.end && viewport.start < span.end
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
enum Choice {
    Other,
    // A write beats a navigation hit. In a shorthand initializer, the
    // spelled value use still beats the implicit field destination.
    Write,
    Read,
    BindingRead,
    Declaration,
}

fn resolved(
    view: &ProjectView,
    input: &SourceFile,
    viewport: Span,
    bundled: &impl Fn(FileId) -> bool,
    cancel: &CancellationToken,
) -> Result<Styles, AnalysisError> {
    let mut choices = BTreeMap::<_, (Choice, Option<Style>)>::new();
    let mut metadata = BTreeMap::new();
    for module in view.modules() {
        cancel.check()?;
        let source = module.source();
        if source.origin_id() != input.id()
            || source.revision() != input.revision()
            || source
                .inline_range()
                .is_some_and(|range| !intersects(range, viewport))
        {
            continue;
        }
        let facts = module.analyze(cancel)?.facts();
        let mut bindings = HashMap::new();
        for binding in facts.names.bindings() {
            cancel.check()?;
            if let Some(declaration) = facts.declarations.target(binding.resolved.clone()) {
                let kind = match binding.resolved {
                    ResolvedName::Param(_) => Kind::Parameter,
                    ResolvedName::Local(_) => Kind::Variable,
                    _ => continue,
                };
                bindings.insert(
                    declaration.id.clone(),
                    Style::new(kind)
                        .with(Modifier::Readonly, binding.writeability.is_val())
                        .with(Modifier::Mutable, binding.writeability.is_var()),
                );
            }
        }
        let owner = |id: &ModuleIdentity| {
            if id == module.identity() {
                Some(module)
            } else {
                view.module_by_identity(id)
            }
        };
        let occurrences = Occurrences::build(view, module, input, cancel)?;
        for site in occurrences
            .sites()
            .filter(|site| intersects(site.span, viewport))
        {
            cancel.check()?;
            // Follow the definition through aliases and public re-exports.
            let (style, origin) = match &site.symbol {
                Symbol::Namespace(id) => (Some(Style::new(Kind::Namespace)), owner(id)),
                Symbol::Declaration(DeclarationId::GenericParameter { owner: id, .. }) => {
                    (Some(Style::new(Kind::TypeParameter)), owner(id.module()))
                }
                Symbol::Declaration(id @ DeclarationId::Binding(_)) => {
                    (bindings.get(id).copied(), Some(module))
                }
                Symbol::Declaration(DeclarationId::Definition(id)) => {
                    let target = owner(id.module());
                    (definition_style(target, id, &mut metadata, cancel)?, target)
                }
            };
            let Some(style) = style else {
                continue;
            };
            let style = style
                .with(Modifier::Declaration, site.declaration)
                .with(Modifier::Modification, site.kind == OccurrenceKind::Write)
                .with(
                    Modifier::DefaultLibrary,
                    origin.is_some_and(|owner| bundled(owner.source().origin_id())),
                );
            let choice = match (site.declaration, site.kind, site.symbol.is_binding()) {
                (true, _, _) => Choice::Declaration,
                (_, OccurrenceKind::Read, true) => Choice::BindingRead,
                (_, OccurrenceKind::Read, false) => Choice::Read,
                (_, OccurrenceKind::Write, _) => Choice::Write,
                (_, OccurrenceKind::Text, _) => Choice::Other,
            };
            let entry = choices
                .entry((site.span.start, site.span.end))
                .or_insert((choice, Some(style)));
            if entry.0 < choice {
                *entry = (choice, Some(style));
            } else if entry.0 == choice && entry.1 != Some(style) {
                entry.1 = None;
            }
        }
    }
    Ok(choices
        .into_iter()
        .filter_map(|(key, (_, style))| Some((key, style?)))
        .collect())
}

fn definition_style(
    module: Option<ModuleView<'_>>,
    id: &DefinitionId,
    metadata: &mut BTreeMap<ModuleIdentity, Styles>,
    cancel: &CancellationToken,
) -> Result<Option<Style>, AnalysisError> {
    let basic = match id.kind() {
        Some(kind) => match kind {
            DefinitionKind::Module => Style::new(Kind::Namespace),
            DefinitionKind::Struct => Style::new(Kind::Struct),
            DefinitionKind::Enum => Style::new(Kind::Enum),
            DefinitionKind::Variant => Style::new(Kind::EnumMember),
            DefinitionKind::Trait => Style::new(Kind::Trait),
            DefinitionKind::TypeAlias | DefinitionKind::AssociatedType => Style::new(Kind::Type),
            DefinitionKind::Function => Style::new(Kind::Function),
            DefinitionKind::Method => Style::new(Kind::Method),
            DefinitionKind::Field => Style::new(Kind::Property),
            DefinitionKind::Static => Style::new(Kind::Variable).with(Modifier::Static, true),
            DefinitionKind::Const => Style::new(Kind::Variable).with(Modifier::Readonly, true),
            DefinitionKind::NativeType => Style::new(Kind::Type).with(Modifier::Native, true),
            DefinitionKind::HostType => Style::new(Kind::Struct).with(Modifier::Host, true),
            DefinitionKind::Impl => return Ok(None),
        },
        None => return Ok(None),
    };
    if !matches!(
        id.kind(),
        Some(
            DefinitionKind::Function
                | DefinitionKind::Method
                | DefinitionKind::Field
                | DefinitionKind::Static
        )
    ) {
        return Ok(Some(basic));
    }
    let Some(module) = module else {
        return Ok(Some(basic));
    };
    let key = DeclarationId::Definition(id.clone());
    let origin = match module.declarations().get(&key) {
        Some(declaration) => Some(declaration.origin),
        None => module
            .signature_declarations(cancel)?
            .get(&key)
            .map(|declaration| declaration.origin),
    };
    let Some(origin) = origin else {
        return Ok(Some(basic));
    };
    if !metadata.contains_key(id.module()) {
        let syntax = module.syntax();
        let names = headers(NodeRef::from(syntax.body()), syntax.full_span(), cancel)?;
        metadata.insert(id.module().clone(), names);
    }
    let style = metadata[id.module()]
        .get(&(origin.range.start, origin.range.end))
        .copied()
        .filter(|style| style.kind == basic.kind)
        .map_or(basic, Style::as_use);
    Ok(Some(style))
}
