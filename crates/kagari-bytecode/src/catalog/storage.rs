use crate::{
    catalog::{
        check,
        graph::{Graph, Work},
        reference_error, require, type_error,
    },
    program::{CompactModule, CompactProgram},
    verify::VerifyError,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    declarations::TypeDefKind,
    exec_types::{PublicItem, proofs::ProofCatalog, verify::private_types},
    ids::FunctionRef,
    layout::{self, EnumLayout, StructLayout},
    statics::{StaticDescriptor, validate_access},
};
use kagari_types::{
    ty::{Ty, substitution::TypeSubstitution},
    visibility::Visibility,
};
use std::{
    collections::{HashMap, HashSet},
    slice,
};

pub(super) struct Storage<'a> {
    owned: HashMap<&'a DefinitionId, &'a StaticDescriptor<FunctionRef>>,
}

impl<'a> Storage<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let mut owned = HashMap::new();
        let mut structures: HashMap<_, &StructLayout> = HashMap::new();
        let mut enumerations: HashMap<_, &EnumLayout> = HashMap::new();
        for module in &program.modules {
            check(cancel)?;
            for slot in &module.statics {
                check(cancel)?;
                if slot.contract.supplier == module.identity {
                    require(
                        owned.insert(&slot.contract.declaration, slot).is_none(),
                        "duplicate static supplier",
                    )?;
                    let body = program
                        .functions
                        .get(slot.initializer.index())
                        .ok_or(VerifyError::InvalidProduct("static initializer index"))?;
                    require(
                        slot.contract.accepts_initializer_identity(&body.identity)
                            && !body.is_async
                            && body.signature.params.is_empty()
                            && body.signature.result == slot.contract.ty,
                        "static initializer contract",
                    )?;
                }
            }
            for layout in &module.structures {
                check(cancel)?;
                require(
                    structures
                        .insert((&layout.declaration, &layout.arguments), layout)
                        .is_none_or(|old| old == layout),
                    "conflicting structure layout",
                )?;
            }
            for layout in &module.enumerations {
                check(cancel)?;
                require(
                    enumerations
                        .insert((&layout.declaration, &layout.arguments), layout)
                        .is_none_or(|old| old == layout),
                    "conflicting enum layout",
                )?;
            }
        }
        for module in &program.modules {
            check(cancel)?;
            validate_access(&module.identity, &module.contract, &module.statics, cancel)
                .map_err(reference_error)?;
            let mut seen = HashSet::new();
            let mut public = HashMap::new();
            for item in &module.contract.public_items {
                if let PublicItem::Static(contract) = item {
                    check(cancel)?;
                    require(
                        public.insert(&contract.declaration, contract).is_none()
                            && owned
                                .get(&contract.declaration)
                                .is_some_and(|slot| &slot.contract == contract),
                        "public static contract",
                    )?;
                }
            }
            for slot in &module.statics {
                check(cancel)?;
                let contract = &slot.contract;
                let local = contract.supplier == module.identity;
                let supplier = graph.owner(&contract.supplier)?;
                require(
                    seen.insert(&contract.declaration)
                        && owned.get(&contract.declaration) == Some(&slot)
                        && if local {
                            public.contains_key(&contract.declaration)
                                == (contract.visibility == Visibility::Public)
                        } else {
                            module
                                .dependencies
                                .iter()
                                .any(|dep| dep.index() == supplier)
                        },
                    "static supplier or access",
                )?;
            }
        }
        Ok(Self { owned })
    }

    pub(super) fn has_initializer(&self, id: &DefinitionId, index: usize) -> bool {
        self.owned
            .get(id)
            .is_some_and(|slot| slot.initializer.index() == index)
    }
}

pub(super) fn verify_applied_layouts(
    graph: &Graph<'_>,
    index: usize,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let module = &graph.program.modules[index];
    for layout in module
        .structures
        .iter()
        .map(AppliedLayout::Struct)
        .chain(module.enumerations.iter().map(AppliedLayout::Enum))
    {
        let (id, arguments, kind) = match layout {
            AppliedLayout::Struct(record) => {
                (&record.declaration, &record.arguments, TypeDefKind::Struct)
            }
            AppliedLayout::Enum(record) => {
                (&record.declaration, &record.arguments, TypeDefKind::Enum)
            }
        };
        check(cancel)?;
        let declaration = graph.nominal(id, index).ok_or(VerifyError::InvalidProduct(
            "layout has no exact declaration",
        ))?;
        require(
            declaration.kind == kind && declaration.generic_params.len() == arguments.len(),
            "layout declaration kind or arity",
        )?;
        require(
            arguments.iter().all(Ty::is_concrete),
            "open executable layout unsupported in Slice 1",
        )?;

        // Linked checks for borrowed layouts use the owner's declaration, not a local copy.
        if id.module() != &module.identity {
            let valid = match (layout, graph.public_type(id, index)) {
                (AppliedLayout::Struct(record), Some(item)) => layout::struct_abi_matches(
                    slice::from_ref(record),
                    id.module(),
                    slice::from_ref(item),
                    cancel,
                )
                .map_err(|_| VerifyError::Cancelled)?,
                (AppliedLayout::Enum(record), Some(item)) => layout::enum_abi_matches(
                    slice::from_ref(record),
                    id.module(),
                    slice::from_ref(item),
                    cancel,
                )
                .map_err(|_| VerifyError::Cancelled)?,
                (AppliedLayout::Struct(record), None) => {
                    private_types::struct_matches(record, declaration, cancel)
                }
                (AppliedLayout::Enum(record), None) => {
                    private_types::enum_matches(record, declaration, cancel)
                }
            };
            check(cancel)?;
            require(valid, "foreign layout ABI")?;
        }
        let substitution = TypeSubstitution::for_owner(id, arguments);
        for bound in substitution
            .apply_bounds(&declaration.bounds, cancel)
            .map_err(type_error)?
        {
            require(
                catalog
                    .constraints_hold(&bound.ty, &bound.constraints, &[], cancel)
                    .map_err(type_error)?,
                "layout application bounds",
            )?;
        }
    }
    Ok(())
}

enum AppliedLayout<'a> {
    Struct(&'a StructLayout),
    Enum(&'a EnumLayout),
}

pub(super) fn verify_fields(
    module: &CompactModule,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut work = Work::new(cancel);
    let mut owners = HashMap::new();
    let mut seen = HashSet::new();
    for schema in &module.external_types {
        work.charge(1)?;
        require(
            owners.insert(&schema.declaration, schema).is_none(),
            "duplicate external Host schema",
        )?;
    }
    for reference in &module.host_fields {
        let owner = owners
            .get(reference.owner())
            .ok_or(VerifyError::InvalidProduct(
                "Host field without exact external schema",
            ))?;
        work.charge(1 + owner.definition.fields.len())?;
        let field = reference.resolve(owner).map_err(reference_error)?;
        require(
            seen.insert(reference)
                && field.host_policy.is_some_and(|policy| policy.readable)
                && field
                    .visibility
                    .allows(reference.owner().module(), &module.identity),
            "duplicate or inaccessible Host field descriptor",
        )?;
    }
    Ok(())
}
