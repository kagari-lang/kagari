//! Portable signatures consumed by loop lowering and source-free admission.
use super::{Protocol, binding, requirements::required_method};
use crate::{
    callable::CallableKind,
    declaration::{Param, TraitDef},
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};

pub(super) fn valid(owner: &DefinitionId, actual: &TraitDef) -> Option<bool> {
    if !actual.bounds.is_empty()
        || !actual.associated_consts.is_empty()
        || !actual.supertraits.is_empty()
        || actual.conversion_adapter.is_some()
    {
        return None;
    }
    let this = Ty::self_type(owner.clone());
    let method = actual.methods.first()?;
    let iterable = Protocol::Iterable.definition();
    let iterator = Protocol::Iterator.definition();
    let item = |owner: &DefinitionId| owner.child(DefinitionKind::AssociatedType, "Item", 0).ok();
    let bound = |owner, member, ty| NominalTy {
        declaration: owner,
        arguments: vec![],
        associated_types: [(member, ty)].into(),
    };
    if owner != &iterator && owner != &iterable {
        let selector = match actual.name.as_str() {
            "FromIterator" => "from_iter",
            "Sum" => "sum",
            "Product" => "product",
            _ => return None,
        };
        let parameter = GenericParam {
            owner: owner.into(),
            position: 0,
        };
        let input = GenericParam {
            owner: owner
                .child(DefinitionKind::Method, selector, 0)
                .ok()?
                .into(),
            position: 0,
        };
        let signature = &method.signature;
        return Some(
            actual.associated_types.is_empty()
                && actual.methods.len() == 1
                && actual.generic_params == [parameter.clone()]
                && method.kind == CallableKind::Required
                && signature.name == selector
                && signature.generic_params == [input.clone()]
                && signature.bounds
                    == [GenericBound {
                        ty: input.as_type(),
                        constraints: vec![bound(
                            iterable.clone(),
                            item(&iterable)?,
                            parameter.as_type(),
                        )],
                    }]
                && signature.params
                    == [Param {
                        name: "source".into(),
                        mutable: false,
                        ty: input.as_type(),
                    }]
                && signature.return_type == this,
        );
    }
    if !actual.generic_params.is_empty()
        || !actual
            .associated_types
            .iter()
            .all(|a| a.generic_params.is_empty() && a.parameter_bounds.is_empty())
    {
        return None;
    }
    let member = item(owner)?;
    if !actual
        .associated_types
        .iter()
        .find(|a| a.declaration == member)?
        .bounds
        .is_empty()
    {
        return None;
    }
    let projection = |member| {
        Ty::new(TyKind::Projection {
            receiver: Box::new(this.clone()),
            interface: Box::new(NominalTy {
                declaration: owner.clone(),
                arguments: vec![],
                associated_types: Default::default(),
            }),
            member,
            arguments: vec![],
        })
    };
    let (name, result) = if owner == &iterator {
        if actual.associated_types.len() != 1
            || actual.methods[1..]
                .iter()
                .any(|method| method.kind != CallableKind::Script)
        {
            return None;
        }
        ("next", binding::option(projection(member)))
    } else {
        if actual.associated_types.len() != 2 || actual.methods.len() != 1 {
            return None;
        }
        let iter = owner
            .child(DefinitionKind::AssociatedType, "Iter", 0)
            .ok()?;
        let cursor = actual
            .associated_types
            .iter()
            .find(|a| a.declaration == iter)?;
        if cursor.bounds
            != [bound(
                iterator.clone(),
                item(&iterator)?,
                projection(member),
            )]
        {
            return None;
        }
        ("iter", projection(iter))
    };
    Some(required_method(method, name, &[("self", this)], &result))
}
