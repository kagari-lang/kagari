//! Source selection for module discovery and item lowering.
//! The parser checks the control forms even inside excluded inline items.

use super::{borrow::Ast, item::ModuleDef, views::ItemView};

pub(crate) enum Control {
    Marker,
    Condition,
}

pub(crate) fn control(path: &str) -> Option<Control> {
    match path {
        "test" => Some(Control::Marker),
        "cfg" => Some(Control::Condition),
        _ => None,
    }
}

/// Whether the item is restricted to the package test variant.
/// Both `#[test] fn f() {}` and `#[cfg(test)] mod m;` select Test.
/// Invalid controls still have parser diagnostics and cannot authorize
/// compilation. Qualified attributes such as `#[tool::test]` are unrelated.
pub fn test_only(item: ItemView<'_>) -> bool {
    item.attributes().any(|attribute| {
        attribute
            .path()
            .is_some_and(|path| control(path.source_text()).is_some())
    })
}

/// Select the same condition when walking inline or external module declarations.
pub fn test_module(module: Ast<'_, ModuleDef>) -> bool {
    test_only(ItemView::ModuleDef(module))
}
