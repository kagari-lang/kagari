//! AST-to-HIR construction, source-site retention and uninterpreted attributes.
//!
//! [`lower_module`] is the standalone convenience entrypoint. Analysis uses the
//! already parsed AST through `lower_module_controlled`. The internal `Lowerer`
//! coordinates slot and source-site allocation. Category modules implement the
//! syntax transformations. No import lookup or type inference happens here.

use crate::{hir::item::Module, lower::context::Lowerer};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::{SourceExtent, SourceFile};
use kagari_syntax::{
    ast::module::ModuleSyntax,
    parser::{Parse, ParseOptions, parse},
};

use std::sync::Arc;

mod attribute;
mod context;
mod expr;
mod item;
mod stmt;
mod ty;

/// A source unit's owned HIR and its matching retained source.
///
/// ```text
/// LoweredModule
/// +-- source: Arc<SourceFile>       // retained text + identity/revision
/// +-- module: Module               // headers, header source sites, and node storage
/// ```
///
/// Lowering preserves incomplete shapes and unresolved names: this value is
/// neither typed nor a code-generation authorization.
#[derive(Debug, Clone)]
pub struct LoweredModule {
    /// Whether this lowering includes test-only declarations in this module.
    pub test: bool,
    /// Authored text and the identity/revision of this lowering's source.
    pub source: Arc<SourceFile>,
    /// Owned declaration collections and node storage.
    pub module: Module,
}

/// Parses and lowers a source file using a fresh lowering identity and default cancellation.
///
/// This convenience entrypoint returns structural HIR, not parse diagnostics or
/// checked analysis. Missing syntax can produce placeholder nodes.
///
/// # Examples
///
/// ```
/// use kagari_hir::{hir::expr::ExprKind, lower::lower_module};
/// use kagari_source::source::SourceFile;
///
/// let source = SourceFile::new("add.kg", "fn add(x: i32) -> i32 { x + 1 }");
/// let lowered = lower_module(&source);
/// let function = &lowered.module.headers.functions[0];
/// let block = lowered.module.block(lowered.module.function_body(function.id).unwrap());
/// let sum = block.tail_expr().unwrap();
/// let ExprKind::Binary { lhs, rhs, .. } = &lowered.module.expr(sum).kind else {
///     panic!("expected the addition node");
/// };
/// assert!(matches!(lowered.module.expr(*lhs).kind, ExprKind::Name { .. }));
/// assert!(matches!(lowered.module.expr(*rhs).kind, ExprKind::Literal(_)));
/// let span = lowered.module.expr_span(sum);
/// // Semantic ranges include written tokens, excluding outer whitespace and comments.
/// assert_eq!(&source.text()[span.start..span.end], "x + 1");
/// ```
/// # Panics
///
/// Panics if a manually supplied inline source extent does not identify a module
/// in its text. SemanticDb validates this association with a recoverable error.
pub fn lower_module(source: &SourceFile) -> LoweredModule {
    let parsed = parse(source, ParseOptions::default(), &Default::default())
        .expect("fresh cancellation token");
    let syntax = supplied_module_syntax(&parsed)
        .expect("inline source extent must identify its syntax body");
    lower_module_controlled(
        Arc::new(source.clone()),
        &syntax,
        false,
        &Default::default(),
    )
}

/// Selects the syntax of a supplied source. Discovered children already have a module view.
/// An inline extent must match a module body's exact range in the retained parse.
pub fn supplied_module_syntax(parsed: &Parse) -> Option<ModuleSyntax> {
    match parsed.source().extent() {
        SourceExtent::Whole => Some(parsed.module()),
        SourceExtent::Inline { range, .. } => ModuleSyntax::at_content_range(parsed, range),
    }
}

/// Lowers a logical AST view into owned HIR paired with its source sites.
/// Set `test` only for modules of the selected package under test.
///
/// The caller must pair the view with its retained source revision and keep parse
/// diagnostics separately. Cancellation may leave partial structural HIR; callers
/// must check the shared token before accepting or publishing the returned module.
pub fn lower_module_controlled(
    source: Arc<SourceFile>,
    module: &ModuleSyntax,
    test: bool,
    cancel: &CancellationToken,
) -> LoweredModule {
    let mut lowerer = Lowerer::new(cancel.clone());
    lowerer.lower_module(module, test);
    LoweredModule {
        test,
        source,
        module: lowerer.finish(),
    }
}
