//! Child module headers and flattened import syntax, before graph construction.

use crate::hir::ids::{ModuleId, UseId};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};

/// One authored use-tree node. Children share their group's written prefix.
/// This owns no source view or resolution result.
#[derive(Debug)]
pub struct ImportPath {
    pub(crate) parent: Option<Arc<ImportPath>>,
    pub(crate) names: SmallVec<[String; 1]>,
}

impl ImportPath {
    /// Flatten borrowed names in source order, including relative roots.
    pub fn segments(&self) -> SmallVec<[&str; 4]> {
        let mut path = SmallVec::new();
        let mut node = Some(self);
        while let Some(part) = node {
            path.extend(part.names.iter().rev().map(String::as_str));
            node = part.parent.as_deref();
        }
        path.reverse();
        path
    }

    pub fn terminal(&self) -> Option<&str> {
        let mut node = Some(self);
        while let Some(part) = node {
            if let Some(last) = part.names.last() {
                return Some(last);
            }
            node = part.parent.as_deref();
        }
        None
    }
}

impl PartialEq for ImportPath {
    fn eq(&self, other: &Self) -> bool {
        self.segments() == other.segments()
    }
}

impl Eq for ImportPath {}

/// A child module header stored in its parent's ModuleItems.modules, not the child HIR.
///
/// ```text
/// pub mod nested { fn value() -> i32 { 1 } }
/// ModuleDecl { id: m, visibility: Public, name: "nested", inline: true }
/// m -> parent.modules[m.index()]; Module::item_site gives the authored site
/// analysis preparation -> separate child SourceUnit and LoweredModule for value
/// ```
///
/// `id` is parent-local allocation metadata; `pub`, the identifier and braces
/// determine visibility, name and `inline`. `mod nested;` gives Private visibility
/// and `inline: false`, requiring external source discovery. Even for inline
/// syntax the function is not embedded in this record or the parent's function
/// collection. Analysis owns child-source preparation and physical-offset routing.
#[derive(Debug, Clone)]
pub struct ModuleDecl {
    /// Parent-local slot in `ModuleItems.modules`.
    pub id: ModuleId,
    /// Visibility declared on the child module header.
    pub visibility: Visibility,
    /// Child module segment as written.
    pub name: String,
    /// Whether the declaration has a braced inline body.
    pub inline: bool,
}

/// One authored use declaration in `ModuleItems.uses`, even when recovery yields no leaves.
///
/// `imports` selects its contiguous flattened leaves in `ModuleItems.imports`. This is
/// structural attachment identity only; import resolution still consumes the leaves.
/// The source map contains the complete declaration range.
#[derive(Debug, Clone)]
pub struct UseDecl {
    pub id: UseId,
    pub imports: Range<usize>,
}

/// One flattened use-tree leaf, stored inline in ModuleItems.imports before resolution.
///
/// ```text
/// pub use pkg::math::{sum as add, value, ops::*};
/// imports = [
///     Import { visibility: Public, path: ["pkg", "math", "sum"],
///              kind: Named { alias: Some("add") } },
///     Import { visibility: Public, path: ["pkg", "math", "value"],
///              kind: Named { alias: None } },
///     Import { visibility: Public, path: ["pkg", "math", "ops"],
///              kind: Glob },
/// ]
/// local_name() -> Some("add"), Some("value"), None respectively
/// ```
///
/// `path.segments()` returns the flattened written path, not a normalized or resolved target.
/// `ImportSite::leaf` is the terminal use-tree leaf token range (including its alias when
/// present); `ImportSite::root` is the outer use-tree token range, here
/// `pkg::math::{sum as add, value, ops::*}`, excluding `pub use` and the semicolon.
/// Editor path-prefix sites derive from the matching authored syntax.
/// Without `pub`, visibility is Private. Import analysis builds directives and
/// Type/Value bindings from these leaves; a glob is not expanded into more HIR
/// Import records, and one named leaf may resolve in both namespaces.
#[derive(Debug, Clone)]
pub struct Import {
    /// Optional explicit namespace category; ordinary use syntax selects both.
    pub namespace: Option<NameNamespace>,
    /// Named/aliased leaf or glob; see the source-to-field examples above.
    pub kind: ImportLeaf,
    /// Written use visibility, retained for later import/re-export access checks.
    pub visibility: Visibility,
    /// Accumulated written segments, including relative roots; a glob excludes `*`.
    /// Recovery may leave this empty. Aliases are stored in `kind`, not this path.
    pub path: Arc<ImportPath>,
}

/// The terminal form of a flattened Import, independent of path and visibility.
///
/// | Source | Kind | Import.local_name() |
/// | --- | --- | --- |
/// | `use pkg::sum;` | `Named { alias: None }` | `Some("sum")` |
/// | `use pkg::sum as add;` | `Named { alias: Some("add") }` | `Some("add")` |
/// | `use pkg as _;` | `Named { alias: Some("_") }` | `None` |
/// | `use pkg::*;` | `Glob` | `None` |
///
/// Named imports retain an optional written alias, not a selected semantic target.
/// Glob expansion and visibility filtering belong to the namespace catalog.
#[derive(Debug, Clone)]
pub enum ImportLeaf {
    /// One selected name; `alias` is the written `as` name, absent when omitted.
    Named {
        /// Explicit local alias; the path terminal supplies the name when absent.
        alias: Option<String>,
    },
    /// `*` imports eligible namespace members; no single local name is stored.
    Glob,
}

impl Import {
    /// Returns the binding name, if this leaf introduces one.
    pub fn local_name(&self) -> Option<&str> {
        match &self.kind {
            ImportLeaf::Named { alias: Some(alias) } => (alias != "_").then_some(alias.as_str()),
            ImportLeaf::Named { alias: None } => self.path.terminal(),
            ImportLeaf::Glob => None,
        }
    }
}
