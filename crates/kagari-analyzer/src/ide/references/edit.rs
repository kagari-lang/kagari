//! Edit admission for identifier and same-parent file renames.

use super::{RenamePlan, WorkspaceQueries, location_key, physical_span, spelling, target::Target};
use crate::{
    file::FileQueries,
    ide::highlight::occurrences::{Occurrences, Symbol},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::pattern::PatternKind,
    imports::{ImportKind, ResolvedTarget},
};
use kagari_sema::{analysis::error::AnalysisError, db::ModuleView, declarations::DeclarationId};
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
};
use kagari_syntax::{ast::visit::NodeRef, lexer::lex, token::TokenKind};
use kagari_types::names::NameNamespace;
use std::collections::BTreeMap;

type EditSet = BTreeMap<(FileId, usize, usize), FileSpan>;

impl WorkspaceQueries<'_> {
    /// Checks whether the basename of a renamed module is an identifier.
    pub fn valid_module_name(name: &str) -> bool {
        valid_identifier(name)
    }

    /// Plans a rename at the cursor. With no replacement name, runs the same
    /// provenance and editability checks for prepareRename.
    ///
    /// Returns no plan when the spelling is ambiguous, a file is read-only,
    /// or different importing selections would rewrite different source tokens.
    pub fn rename(
        &self,
        file: FileId,
        offset: usize,
        new_name: Option<&str>,
        editable: impl Fn(FileId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<RenamePlan>, AnalysisError> {
        let Some(target) = self.select(file, offset, cancel)? else {
            return Ok(None);
        };
        if target.ambiguous_alias {
            return Ok(None);
        }
        if target.alias.is_none() {
            if let Symbol::Namespace(identity) = &target.symbol
                && self.owners.iter().any(|view| {
                    view.module_by_identity(identity)
                        .is_some_and(|module| module.source().inline_range().is_none())
                })
            {
                // External modules have a physical path tied to their name.
                return Ok(None);
            }
            if let Symbol::Declaration(DeclarationId::Definition(id)) = &target.symbol
                && id.kind() == Some(DefinitionKind::Method)
                && id.parent().is_some_and(|parent| {
                    matches!(
                        parent.kind(),
                        Some(DefinitionKind::Trait | DefinitionKind::Impl)
                    )
                })
            {
                // Method names can participate in a trait contract across receiver types.
                return Ok(None);
            }
        }
        let name = if target.alias.is_some() {
            let Some(name) = self
                .physical
                .file(file)
                .and_then(|doc| spelling(doc, target.selected))
            else {
                return Ok(None);
            };
            name
        } else {
            &target.name
        };
        self.rename_target(&target, name, new_name, editable, cancel)
    }

    /// Plans the source side of renaming a physical non-root module in place.
    /// The caller checks the old/new paths, including same-parent placement,
    /// destination availability and matching flat or nested layout.
    pub fn rename_module(
        &self,
        file: FileId,
        name: &str,
        editable: impl Fn(FileId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<RenamePlan>, AnalysisError> {
        let mut module_target: Option<Target> = None;
        for view in self.consumers {
            cancel.check()?;
            let Some(module) = view.module(file) else {
                continue;
            };
            let Some(target) = Target::module(view, module.identity(), Span::default()) else {
                return Ok(None);
            };
            if module_target
                .as_ref()
                .is_some_and(|previous| !previous.same_declaration(&target))
            {
                return Ok(None);
            }
            module_target = Some(target);
        }
        let Some(target) = module_target else {
            return Ok(None);
        };
        self.rename_target(&target, &target.name, Some(name), editable, cancel)
    }

    fn rename_target(
        &self,
        target: &Target,
        name: &str,
        new_name: Option<&str>,
        editable: impl Fn(FileId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<RenamePlan>, AnalysisError> {
        let Some(origin) = target.alias.or(target.origin) else {
            return Ok(None);
        };
        if !editable(origin.file) {
            return Ok(None);
        }
        if new_name.is_some_and(|replacement| !valid_identifier(replacement)) {
            return Ok(None);
        }
        let replacement = new_name.filter(|&replacement| replacement != name);
        let variant = match &target.symbol {
            Symbol::Declaration(DeclarationId::Definition(id))
                if id.kind() == Some(DefinitionKind::Variant) =>
            {
                Some(id)
            }
            _ => None,
        };
        let mut ids = self.candidates(&target.scope, name, cancel)?;
        // A glob consumer can acquire a new bare variant without ever
        // spelling the old one. Inspect its existing pattern names too.
        if let (Some(_), Some(replacement), Some(files)) = (variant, replacement, &mut ids) {
            match self.candidates(&target.scope, replacement, cancel)? {
                Some(other) => files.extend(other),
                None => ids = None,
            }
        }
        let mut all = EditSet::new();
        let mut per_view = Vec::with_capacity(self.consumers.len());
        let mut rejected = false;
        for view in self.consumers {
            let mut edits = EditSet::new();
            let alias = target.alias_scope(view, cancel)?;
            if target.alias.is_some() && alias.is_none() {
                per_view.push((view, edits));
                continue;
            }
            let scope = alias.as_ref().unwrap_or(&target.scope);
            self.visit(
                view,
                target,
                scope,
                ids.as_ref(),
                cancel,
                |module, document, sites, symbol| {
                    if let (Some(variant), Some(replacement)) = (variant, replacement)
                        && captures_pattern(module, variant, name, replacement, cancel)?
                    {
                        rejected = true;
                        return Ok(());
                    }
                    let mut matches = EditSet::new();
                    for site in sites.sites() {
                        cancel.check()?;
                        if site.symbol == *symbol
                            && spelling(document, site.span) == Some(name)
                            && site.alias == target.alias
                        {
                            let location = physical_span(document, site.span);
                            if !editable(document.id())
                                || site.ambiguous_alias
                                || new_name
                                    .filter(|&replacement| replacement != name)
                                    .is_some_and(|replacement| {
                                        collides_with_declared(
                                            module,
                                            target,
                                            replacement,
                                            site.declaration,
                                        )
                                    })
                            {
                                rejected = true;
                                break;
                            }
                            matches.insert(location_key(location), location);
                        }
                    }
                    if matches.is_empty() || rejected {
                        return Ok(());
                    }
                    for site in sites.sites() {
                        cancel.check()?;
                        let location = physical_span(document, site.span);
                        if matches.contains_key(&location_key(location))
                            && (site.symbol != *symbol || site.alias != target.alias)
                        {
                            // One identifier can name two bindings, e.g. a field shorthand.
                            rejected = true;
                            return Ok(());
                        }
                    }
                    if ambiguous_edits(
                        module,
                        document,
                        sites,
                        &matches,
                        origin,
                        replacement.filter(|_| target.symbol.is_binding()),
                        cancel,
                    )? {
                        rejected = true;
                        return Ok(());
                    }
                    if let Some(replacement) = replacement
                        && collides_with_uses(
                            module,
                            target,
                            document,
                            &matches,
                            replacement,
                            cancel,
                        )?
                    {
                        rejected = true;
                        return Ok(());
                    }
                    edits.append(&mut matches);
                    Ok(())
                },
            )?;
            if rejected {
                return Ok(None);
            }
            all.extend(edits.iter().map(|(key, site)| (*key, *site)));
            per_view.push((view, edits));
        }

        if all.is_empty()
            || per_view.iter().any(|(view, edits)| {
                all.iter().any(|(key, site)| {
                    view.physical_sources().file(site.file).is_some() && !edits.contains_key(key)
                })
            })
        {
            return Ok(None);
        }
        Ok(Some(RenamePlan {
            selected: target.selected,
            changes: all.into_values().collect(),
        }))
    }
}

fn valid_identifier(name: &str) -> bool {
    let tokens = lex(name);
    name != "_"
        && tokens.len() == 2
        && tokens[0].kind == TokenKind::Ident
        && tokens[0].span.end == name.len()
}

fn collides_with_declared(
    module: ModuleView<'_>,
    target: &Target,
    name: &str,
    declaration: bool,
) -> bool {
    if let Some(alias) = target.alias {
        let introduces_alias = module
            .names()
            .imports
            .directives
            .iter()
            .any(|directive| directive.span == Some(alias));
        return introduces_alias && scope_has_name(module, name);
    }
    if !declaration || target.symbol.is_binding() {
        return false;
    }
    match &target.symbol {
        Symbol::Declaration(DeclarationId::Definition(id)) if !id.is_root() && id.parent().is_some_and(|parent| !parent.is_root()) => {
            module.declarations().iter().any(|other| other.name == name
                && matches!(&other.id, DeclarationId::Definition(other_id) if other_id.parent() == id.parent()))
        }
        _ => scope_has_name(module, name),
    }
}

fn scope_has_name(module: ModuleView<'_>, name: &str) -> bool {
    NameNamespace::ALL.into_iter().any(|namespace| {
        module
            .names()
            .imports
            .scope
            .candidates(name, namespace)
            .is_some()
    })
}

/// Renaming a visible variant can turn an untouched binding into a
/// constructor test. The program may still type check and select a new arm.
fn captures_pattern(
    module: ModuleView<'_>,
    variant: &DefinitionId,
    old: &str,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let names = module.names();
    let visible = matches!(
        names.imports.scope.lookup(old, NameNamespace::Value).and_then(|binding| binding.target()),
        Some(ResolvedTarget::Source(item)) if names.catalog.source_definition(&item) == Some(variant)
    );
    // The old name may be hidden behind a stronger binding in an
    // intermediate re-export. Its replacement can still flow through a glob.
    if !visible
        && !names
            .imports
            .directives
            .iter()
            .any(|d| matches!(d.kind, ImportKind::Glob))
    {
        return Ok(false);
    }
    let nodes = &module.lowered().module.nodes;
    for (_, pattern) in nodes.patterns() {
        cancel.check()?;
        if let PatternKind::Name { local } = pattern.kind
            && nodes.local(local).name == name
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A payload shorthand can also name a field with no independent symbol
/// (e.g. a named enum variant). A pattern or parameter list introduces all
/// its names together, before they are visible to the ordinary scope check.
fn ambiguous_edits(
    module: ModuleView<'_>,
    document: &SourceFile,
    sites: &Occurrences,
    edits: &EditSet,
    origin: FileSpan,
    replacement: Option<&str>,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let mut group = None;
    let mut shorthand = false;
    module.syntax().visit_owned(&mut |node| {
        if shorthand || cancel.check().is_err() {
            return false;
        }
        let span = node.body_span();
        if edits
            .range((document.id(), span.start, 0)..(document.id(), span.end, 0))
            .next()
            .is_none()
        {
            return false;
        }
        match node {
            NodeRef::PatternField(field) => shorthand = field.pattern().is_none(),
            NodeRef::FieldInit(field) => shorthand = field.value().is_none(),
            NodeRef::Pattern(_) | NodeRef::ParamList(_) | NodeRef::ClosureParamList(_)
                if span.start <= origin.range.start && origin.range.end <= span.end =>
            {
                group.get_or_insert(span);
            }
            _ => {}
        }
        true
    });
    cancel.check()?;
    if shorthand {
        return Ok(true);
    }
    if let Some((span, name)) = group.zip(replacement) {
        for site in sites.sites() {
            cancel.check()?;
            if site.declaration
                && site.symbol.is_binding()
                && span.start <= site.span.start
                && site.span.end <= span.end
                && spelling(document, site.span) == Some(name)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn collides_with_uses(
    module: ModuleView<'_>,
    target: &Target,
    document: &SourceFile,
    sites: &EditSet,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    // Qualification is based on source tokens so comments between the separator
    // and name do not make a qualified path look like a local binding.
    let tokens = lex(document.text());
    let mut previous = None;
    let queries = FileQueries::new(module, cancel)?;
    for token in tokens.iter() {
        cancel.check()?;
        if matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment
        ) {
            continue;
        }
        let location = physical_span(document, token.span);
        if sites.contains_key(&location_key(location))
            && !matches!(previous, Some(TokenKind::ColonColon | TokenKind::Dot))
        {
            let scope = queries.bindings_in_scope(token.span.start, token.span.start);
            let local = scope.occupied.contains(name)
                && !scope.visible.iter().any(|other| {
                    other.declaration.name == name
                        && Some(other.declaration.origin) == target.origin
                });
            if local || scope_has_name(module, name) {
                return Ok(true);
            }
        }
        previous = Some(token.kind.clone());
    }
    Ok(false)
}
