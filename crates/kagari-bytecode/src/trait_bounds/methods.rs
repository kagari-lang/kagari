//! Validate each slot against the exact applied declaration and target signature.
use crate::module::{BytecodeModule, CallableTarget};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::exec_types::{PublicItem, proofs::ProofCatalog};
use kagari_types::{
    callable::Signature,
    ty::{
        Ty,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};

pub(super) fn valid(
    module: &BytecodeModule,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    for table in &module.interface_tables {
        let Some(abi) = module.public_items.iter().find_map(|item| match item {
            PublicItem::InterfaceTable(abi) if abi.key == table.key => Some(abi),
            _ => None,
        }) else {
            return Ok(false);
        };
        for slot in &table.methods {
            let signature = match slot.target {
                CallableTarget::Script(target) => {
                    let Some(function) = module.functions.get(target.index()) else {
                        return Ok(false);
                    };
                    let semantic = &function.metadata.semantic;
                    let Some(params) = (0..function.metadata.params.len())
                        .map(|index| semantic.params.get(&index).cloned())
                        .collect::<Option<Vec<_>>>()
                    else {
                        return Ok(false);
                    };
                    let Some(result) = semantic.result.clone() else {
                        return Ok(false);
                    };
                    Signature { params, result }
                }
                CallableTarget::Native(target) => {
                    let Some(import) = module.native_imports.get(target.index()) else {
                        return Ok(false);
                    };
                    import.signature.clone()
                }
            };
            let Some(name) = slot.method.name() else {
                return Ok(false);
            };
            let Some(method) = abi
                .methods
                .iter()
                .find(|method| method.signature.name == name)
            else {
                return Ok(false);
            };
            let mut applied = TypeSubstitution::default();
            if table.arguments.len() != abi.generic_params.len() {
                return Ok(false);
            }
            for (parameter, argument) in abi.generic_params.iter().zip(&table.arguments) {
                applied.bind(&parameter.owner, parameter.position, argument);
            }
            let normalize = |ty: &Ty, substitution: &TypeSubstitution<'_>| {
                catalog.normalize(&substitution.apply(ty, cancel)?, cancel)
            };
            let expected = Signature {
                params: method
                    .signature
                    .params
                    .iter()
                    .map(|param| normalize(&param.ty, &applied))
                    .collect::<Result<_, _>>()?,
                result: normalize(&method.signature.return_type, &applied)?,
            };
            let actual = Signature {
                params: signature
                    .params
                    .iter()
                    .map(|ty| catalog.normalize(ty, cancel))
                    .collect::<Result<_, _>>()?,
                result: catalog.normalize(&signature.result, cancel)?,
            };
            if actual != expected {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
