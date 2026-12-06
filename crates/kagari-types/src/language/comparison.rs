//! Language requirements for source-owned public comparison declarations.
use super::{Protocol, binding, requirements::required_method};
use crate::{
    declaration::TraitDef,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use kagari_base::identity::definition::DefinitionId;

fn bare(declaration: DefinitionId) -> NominalTy {
    NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    }
}

/// Required binary operation, shared with implicit callable verification.
pub(crate) fn operation(kind: Protocol) -> Option<(&'static str, Ty)> {
    let ordering = || Ty::enumeration(bare(binding::ordering_declaration()));
    match kind {
        Protocol::PartialEq => Some(("eq", Ty::builtin(BuiltinType::Bool))),
        Protocol::PartialOrd => Some(("partial_cmp", binding::option(ordering()))),
        Protocol::Ord => Some(("cmp", ordering())),
        _ => None,
    }
}

/// Check the exact portable declaration of a comparison role. The caller must
/// establish public membership; an interned trait or member is not a declaration.
pub fn trait_shape_valid(owner: &DefinitionId, actual: &TraitDef) -> bool {
    let Some(role) = Protocol::from_definition(owner) else {
        return false;
    };
    let parents: &[Protocol] = match role {
        Protocol::PartialEq => &[],
        Protocol::Eq | Protocol::PartialOrd => &[Protocol::PartialEq],
        Protocol::Ord => &[Protocol::Eq, Protocol::PartialOrd],
        _ => return false,
    };
    if actual.name != role.name()
        || !actual.generic_params.is_empty()
        || !actual.bounds.is_empty()
        || !actual.associated_types.is_empty()
        || !actual.associated_consts.is_empty()
        || actual.conversion_adapter.is_some()
        || actual.supertraits.len() != parents.len()
        || !parents
            .iter()
            .zip(&actual.supertraits)
            .all(|(role, parent)| {
                role.definition() == parent.declaration
                    && parent.arguments.is_empty()
                    && parent.associated_types.is_empty()
            })
    {
        return false;
    }
    if role == Protocol::Eq {
        return actual.methods.is_empty();
    }
    let ([method], Some((name, result))) = (actual.methods.as_slice(), operation(role)) else {
        return false;
    };
    required_method(
        method,
        name,
        &[
            ("self", Ty::self_type(owner.clone())),
            ("other", Ty::self_type(owner.clone())),
        ],
        &result,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        callable::CallableKind,
        declaration::{FnDecl, FnSignatureCore, Param},
    };

    #[test]
    fn partial_order_requires_the_exact_method_and_result_application() {
        let owner = Protocol::PartialOrd.definition();
        let parent = Protocol::PartialEq.definition();
        let option = binding::option_declaration();
        let ordering = binding::ordering_declaration();
        let mut contract = TraitDef {
            name: "PartialOrd".into(),
            supertraits: vec![bare(parent)],
            generic_params: vec![],
            bounds: vec![],
            associated_consts: vec![],
            associated_types: vec![],
            conversion_adapter: None,
            methods: vec![FnDecl {
                signature: FnSignatureCore {
                    name: "partial_cmp".into(),
                    params: ["self", "other"]
                        .map(|name| Param {
                            name: name.into(),
                            ty: Ty::self_type(owner.clone()),
                            mutable: false,
                        })
                        .into(),
                    return_type: Ty::enumeration(NominalTy {
                        arguments: vec![Ty::enumeration(bare(ordering.clone()))],
                        ..bare(option)
                    }),
                    generic_params: vec![],
                    bounds: vec![],
                },
                kind: CallableKind::Required,
            }],
        };
        assert!(trait_shape_valid(&owner, &contract));
        contract.methods[0].signature.name = "cmp".into();
        assert!(!trait_shape_valid(&owner, &contract));
        contract.methods[0].signature.name = "partial_cmp".into();
        contract.methods[0].kind = CallableKind::Script;
        assert!(!trait_shape_valid(&owner, &contract));
        contract.methods[0].kind = CallableKind::Required;
        contract.methods[0].signature.return_type = Ty::enumeration(bare(ordering));
        assert!(!trait_shape_valid(&owner, &contract));
    }
}
