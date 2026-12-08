use crate::compact::{
    catalog::{graph::Graph, require},
    verify::VerifyError,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::exec_types::PublicItem;
use kagari_types::language::{
    Protocol, constructors::NativeTypeConstructor, requirements::trait_shape_valid,
};

/// Bind builtin formatting to the canonical, reachable authored trait.
pub(in crate::compact) fn format_member(
    graph: &Graph<'_>,
    owner: usize,
    protocol: Protocol,
) -> Result<DefinitionId, VerifyError> {
    let (method, missing, invalid) = match protocol {
        Protocol::Display => (
            "display",
            "missing checked String Display authority",
            "invalid checked String Display authority",
        ),
        Protocol::Debug => (
            "debug",
            "missing checked builtin Debug authority",
            "invalid checked builtin Debug authority",
        ),
        _ => unreachable!("formatting protocol"),
    };
    let id = protocol.definition();
    let missing = VerifyError::InvalidProduct(missing);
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
        invalid,
    )?;
    id.child(DefinitionKind::Method, method, 0)
        .map_err(|_| missing)
}
