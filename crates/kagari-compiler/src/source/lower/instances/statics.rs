//! Reserve supplier-local initializer indices before planning any ordinary callable.
use crate::source::lower::{
    MirLoweringError,
    instances::{
        Instance, InstanceBody, InstanceClassification, InstanceKey, InstancePlanner,
        limit_diagnostic,
    },
    statics::static_contract,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::statics::StaticDescriptor;
use kagari_hir::hir::{ids::StaticId, item::Item};
use kagari_mir::ids::{InstanceId, ModuleSlotId};
use kagari_sema::resolver::resolved::ResolvedName;

impl InstancePlanner<'_> {
    pub(crate) fn enqueue_statics(&mut self) -> Result<(), MirLoweringError> {
        let module = self.module;

        // This prefix is shared by all importing planners. No layout/adapter work
        // may enqueue a callable until every initializer has its reserved index.
        if self.changes.is_some() {
            for cell in &module.provenance().initializers {
                let Some(ResolvedName::Static(id)) = module
                    .environment()
                    .declarations()
                    .definition_target(&cell.declaration)
                else {
                    return Err(MirLoweringError::MissingBinding("new static declaration"));
                };
                self.enqueue_initializer(id)?;
            }
        } else {
            for item in &module.headers().statics {
                self.enqueue_initializer(item.id)?;
            }
        }
        Ok(())
    }

    fn enqueue_initializer(&mut self, item: StaticId) -> Result<(), MirLoweringError> {
        self.check()?;
        let module = self.module;
        let span = module
            .declaration_span(Item::Static(item))
            .expect("admitted static span");
        if self.static_slots.len() >= u16::MAX as usize {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "module slots",
                u16::MAX as usize,
                span,
            )));
        }
        let contract = static_contract(module, self.module_catalog, item);
        let key = InstanceKey {
            generated: None,
            declaration: contract.declaration.clone(),
            arguments: Vec::new(),
        };
        let id = self.next_instance_id(span)?;
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::StaticInitializer(contract.declaration.clone()),
            callable: None,

            origin: Some(self.owner_identity().clone()),
            id,
            body: InstanceBody::Static(item),
            key,
            substitution: Default::default(),
            closure: None,
            protocol: None,
        });
        self.static_slots.push(StaticDescriptor {
            contract,
            initializer: id,
        });
        self.record_layout_root(
            &module.environment().signatures().statics()[&item],
            &Default::default(),
            span,
        )?;
        Ok(())
    }

    pub(crate) fn static_slot(
        &mut self,
        declaration: DefinitionId,
    ) -> Result<ModuleSlotId, MirLoweringError> {
        self.check()?;
        if let Some(index) = self
            .static_slots
            .iter()
            .position(|slot| slot.contract.declaration == declaration)
        {
            return Ok(ModuleSlotId::new(index));
        }
        let supplier =
            self.declaration_module(&declaration)
                .ok_or(MirLoweringError::MissingBinding(
                    "static supplier source module",
                ))?;
        let Some(ResolvedName::Static(id)) = supplier
            .environment()
            .declarations()
            .definition_target(&declaration)
        else {
            return Err(MirLoweringError::MissingBinding(
                "static supplier declaration",
            ));
        };
        // Full products reserve the supplier's static prefix in header order.
        // A patch resolves imported cells by contract, without reading that prefix.
        let initializer = id.index();
        let scoped = self.source_catalog(supplier)?;
        let contract = static_contract(supplier, scoped.view(), id);
        let span = supplier
            .declaration_span(Item::Static(id))
            .expect("admitted static span");
        let previous = self
            .span_origin
            .replace(supplier.source().module_identity().clone());
        self.record_layout_root(
            &supplier.environment().signatures().statics()[&id],
            &Default::default(),
            span,
        )?;
        if self.static_slots.len() >= u16::MAX as usize {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "module slots",
                u16::MAX as usize,
                span,
            )));
        }
        let slot = ModuleSlotId::new(self.static_slots.len());
        self.span_origin = previous;
        self.static_slots.push(StaticDescriptor {
            contract,
            initializer: InstanceId::new(initializer),
        });
        Ok(slot)
    }
}
