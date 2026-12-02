//! Declaration policy sites and module identities projected from typed attributes.

use kagari_common::{
    identity::{ModuleIdentity, ModuleIdentityError},
    span::Span,
};
use kagari_hir::{
    analysis::FileAnalysis,
    hir::{attribute::AttributeTarget, item::Item},
};

/// A policy target's lexical range and optional child-module scope.
pub(crate) struct PolicySite {
    pub declaration: Span,
    pub module: Option<ModuleIdentity>,
}

/// A `mod child;` policy carries the same module identity as `child.kgr` in the
/// source graph. External inheritance must not be inferred from byte spans.
pub(crate) fn policy_site(
    file: &FileAnalysis,
    target: AttributeTarget,
) -> Result<PolicySite, ModuleIdentityError> {
    let module = &file.result().facts().lowered.module;
    let inherited = if let AttributeTarget::Item(Item::Module(id)) = target {
        let child = &module.modules[id.index()];
        assert_eq!(child.id, id, "module declaration slot mismatch");
        Some(file.source().module_identity().child(&child.name)?)
    } else {
        None
    };
    Ok(PolicySite {
        declaration: module.attribute_target_origin(target).diagnostic_span(),
        module: inherited,
    })
}
