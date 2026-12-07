use crate::compact::{
    catalog::{graph::Graph, require},
    verify::VerifyError,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::exec_types::PublicItem;
use kagari_types::language::{
    Protocol, constructors::NativeTypeConstructor, requirements::trait_shape_valid,
};

/// Bind the fixed builtin operation to the canonical, reachable authored
/// trait. Product admission separately prohibits Display overrides for builtins.
pub(in crate::compact) fn display_member(
    graph: &Graph<'_>,
    owner: usize,
) -> Result<DefinitionId, VerifyError> {
    let id = Protocol::Display.definition();
    let missing = VerifyError::InvalidProduct("missing checked String Display authority");
    let abi = graph.public_trait(&id, owner).ok_or(missing)?;
    let constructor = NativeTypeConstructor::String;
    let string = constructor.declaration();
    let trait_owner = graph.owner(id.module())?;
    require(
        abi.methods.len() == 1
            && abi.supertraits.is_empty()
            && abi.generic_params.is_empty()
            && abi.associated_types.is_empty()
            && abi.associated_consts.is_empty()
            && abi.bounds.is_empty()
            && abi.methods[0].signature.params.len() == 1
            && abi.methods[0].signature.generic_params.is_empty()
            && abi.methods[0].signature.bounds.is_empty()
            && abi.methods[0].host_policy.is_none()
            && abi.methods[0].method_policy == Default::default()
            && trait_shape_valid(&id, &abi.semantic())
            && matches!(graph.public_type(&string, trait_owner), Some(PublicItem::Type(ty)) if constructor.shape_valid(ty.shape())),
        "invalid checked String Display authority",
    )?;
    id.child(DefinitionKind::Method, "display", 0)
        .map_err(|_| missing)
}
