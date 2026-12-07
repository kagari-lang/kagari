use std::collections::HashMap;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::compact::{
    program::{CompactModule, SlotBank},
    word::{AggregateMember, Operands},
};
use kagari_exec::{
    exec_types::named::correspondence::normalization::{
        DefinitionNormalization, NormalizeDefinitions,
    },
    layout::{EnumVariantLayout, StructFieldLayout},
};
use kagari_types::ty::Ty;

use super::{LinkError, poll, reload::ReloadPlan};

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) enum AggregateSite {
    Construct {
        tag: u16,
        counts: [usize; 2],
    },
    Field {
        variant: Option<u16>,
        bank: SlotBank,
        offset: usize,
    },
    EnumTag {
        variants: usize,
    },
    TestVariant {
        variants: usize,
        expected: u16,
    },
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct LayoutKey {
    declaration: DefinitionId,
    arguments: Vec<Ty>,
}

#[derive(Debug, PartialEq, Eq)]
enum LayoutContract {
    Struct(Vec<StructFieldLayout>),
    Enum(Vec<EnumVariantLayout>),
}

/// Retained contracts keyed by nominal application, independent of module-local
/// wire numbering or the module in which an application was used.
#[derive(Debug, Default)]
pub(super) struct AggregateContracts(HashMap<LayoutKey, LayoutContract>);

impl DefinitionReferences for AggregateContracts {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for (key, layout) in &self.0 {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            visit(&key.declaration)?;
            key.arguments.visit_definition_ids(visit, cancel)?;
            match layout {
                LayoutContract::Struct(fields) => fields.visit_definition_ids(visit, cancel)?,
                LayoutContract::Enum(variants) => variants.visit_definition_ids(visit, cancel)?,
            }
        }
        Ok(())
    }
}

impl NormalizeDefinitions for LayoutKey {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            declaration: mapper.reference(&self.declaration)?,
            arguments: self.arguments.normalize_definitions(mapper)?,
        })
    }
}

impl NormalizeDefinitions for LayoutContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(match self {
            Self::Struct(fields) => Self::Struct(fields.normalize_definitions(mapper)?),
            Self::Enum(variants) => Self::Enum(variants.normalize_definitions(mapper)?),
        })
    }
}

impl AggregateContracts {
    pub(super) fn module(
        &mut self,
        module: &CompactModule,
        cancel: &CancellationToken,
    ) -> Result<ModuleAggregates, LinkError> {
        let mut structures = Vec::with_capacity(module.structures.len());
        let mut enums = Vec::with_capacity(module.enumerations.len());
        for layout in &module.structures {
            poll(cancel)?;
            self.insert(
                &layout.declaration,
                &layout.arguments,
                LayoutContract::Struct(layout.fields.clone()),
            );
            structures.push(TailPlan::new(
                layout.fields.iter().map(|field| &field.ty),
                cancel,
            )?);
        }
        for layout in &module.enumerations {
            poll(cancel)?;
            self.insert(
                &layout.declaration,
                &layout.arguments,
                LayoutContract::Enum(layout.variants.clone()),
            );
            let mut variants = Vec::with_capacity(layout.variants.len());
            for variant in &layout.variants {
                poll(cancel)?;
                variants.push(TailPlan::new(variant.payload.iter(), cancel)?);
            }
            enums.push(variants);
        }
        Ok(ModuleAggregates { structures, enums })
    }

    fn insert(&mut self, declaration: &DefinitionId, arguments: &[Ty], contract: LayoutContract) {
        let key = LayoutKey {
            declaration: declaration.clone(),
            arguments: arguments.to_vec(),
        };
        // Independent compact verification already reconciles repeated layouts.
        self.0.entry(key).or_insert(contract);
    }

    pub(super) fn check_reload(
        &self,
        previous: &Self,
        plan: &ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut next = HashMap::with_capacity(self.0.len());
        for (key, layout) in &self.0 {
            poll(cancel)?;
            let normalized = plan.candidate.normalize(key, cancel)?;
            if next.insert(normalized, layout).is_some() {
                return Err(LinkError::IncompatibleAggregateLayout(
                    key.declaration.clone(),
                ));
            }
        }
        for (key, old) in &previous.0 {
            poll(cancel)?;
            // An escaped object may survive any number of publications. Don't
            // allow a missing layout to drop the baseline for a later reload.
            let normalized = plan.previous.normalize(key, cancel)?;
            let preserved = match next.get(&normalized) {
                Some(candidate) => plan.equivalent(old, *candidate, cancel)?,
                None => false,
            };
            if !preserved {
                return Err(LinkError::IncompatibleAggregateLayout(
                    key.declaration.clone(),
                ));
            }
        }
        Ok(())
    }
}

/// Temporary plans indexed like the verified module, shared by all its sites.
pub(super) struct ModuleAggregates {
    structures: Vec<TailPlan>,
    enums: Vec<Vec<TailPlan>>,
}

impl ModuleAggregates {
    pub(super) fn site(&self, operands: Operands) -> Option<AggregateSite> {
        let site = match operands {
            Operands::Construct {
                layout, variant, ..
            } => {
                let index = layout as usize;
                let (tag, tail) = match variant {
                    None => (0, &self.structures[index]),
                    Some(variant) => (variant as u16, &self.enums[index][variant as usize]),
                };
                AggregateSite::Construct {
                    tag,
                    counts: tail.counts,
                }
            }
            Operands::StructFieldWrite { layout, field, .. } => {
                self.structures[layout as usize].field(field, None)
            }
            Operands::AggregateRead { layout, member, .. } => {
                let index = layout as usize;
                match member {
                    AggregateMember::Field(field) => self.structures[index].field(field, None),
                    AggregateMember::Payload { variant, field } => {
                        self.enums[index][variant as usize].field(field, Some(variant as u16))
                    }
                    AggregateMember::Tag => AggregateSite::EnumTag {
                        variants: self.enums[index].len(),
                    },
                    AggregateMember::Variant(expected) => AggregateSite::TestVariant {
                        variants: self.enums[index].len(),
                        expected: expected as u16,
                    },
                }
            }
            _ => return None,
        };
        Some(site)
    }
}

struct TailPlan {
    counts: [usize; 2],
    fields: Vec<(SlotBank, usize)>,
}

impl TailPlan {
    fn new<'a>(
        types: impl ExactSizeIterator<Item = &'a Ty>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut refs = 0;
        let mut scalars = 0;
        let mut fields = Vec::with_capacity(types.len());
        for ty in types {
            poll(cancel)?;
            let bank = SlotBank::for_value(ty);
            let count = match bank {
                SlotBank::Ref => &mut refs,
                SlotBank::Scalar => &mut scalars,
            };
            fields.push((bank, *count));
            *count += 1;
        }
        Ok(Self {
            counts: [refs, scalars],
            fields,
        })
    }

    fn field(&self, field: u32, variant: Option<u16>) -> AggregateSite {
        let (bank, offset) = self.fields[field as usize];
        AggregateSite::Field {
            variant,
            bank,
            offset,
        }
    }
}
