//! Checked implementation headers for public API documentation.

use super::{implementation_header, predicate_mentions};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_sema::program::{CheckedProgram, exports::TypeExport};
use kagari_source::identity::FileSpan;
use kagari_types::ty::TyKind;
use std::collections::HashSet;

/// One public implementation with a source link to its requested protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedImplementation {
    pub receiver: DefinitionId,
    pub site: FileSpan,
    pub header: String,
}

/// List each exported receiver's generated implementations once, including
/// re-exports. Hide conditions that mention inaccessible local declarations.
pub fn public_derived_implementations(
    program: &CheckedProgram,
    cancel: &CancellationToken,
) -> Result<Vec<DerivedImplementation>, Cancelled> {
    let mut public = HashSet::new();
    for namespace in program.exports().namespaces().values() {
        cancel.check()?;
        for export in namespace.types.values() {
            if let TypeExport::Declaration(id) = export {
                public.insert(id);
            }
        }
    }
    let mut rows = Vec::new();
    for module in program.modules() {
        let mut requests = module.declarations.derived_impls().peekable();
        if requests.peek().is_none() {
            continue;
        }
        let catalog = module.aggregates.scope(cancel)?;
        for (id, request) in requests {
            cancel.check()?;
            let signature = catalog
                .implementation_signature(id)
                .expect("checked derive");
            let (TyKind::Struct(owner) | TyKind::ValueStruct(owner) | TyKind::Enum(owner)) =
                signature.for_type.kind()
            else {
                unreachable!("checked derive receiver")
            };
            if !public.contains(&owner.declaration) {
                continue;
            }
            let private = |ty: &DefinitionId| {
                ty.module().package() == id.module().package() && !public.contains(ty)
            };
            rows.push(DerivedImplementation {
                receiver: owner.declaration.clone(),
                site: module
                    .lowered
                    .source
                    .span(request.site)
                    .expect("checked derive site"),
                header: implementation_header(signature, predicate_mentions(signature, private)),
            });
        }
    }
    Ok(rows)
}
