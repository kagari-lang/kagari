//! Reserve supplier-local initializer indices before planning any ordinary callable.
use crate::source::lower::{
    MirLoweringError,
    instances::{
        Instance, InstanceBody, InstanceClassification, InstanceKey, InstancePlanner,
        limit_diagnostic,
    },
    statics::static_contract,
};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId};
use kagari_contract::statics::StaticDescriptor;
use kagari_hir::{hir::item::Item, resolver::resolved::ResolvedName};
use kagari_mir::ids::{InstanceId, ModuleSlotId};

impl InstancePlanner<'_> {
    pub(crate) fn enqueue_statics(&mut self) -> Result<(), MirLoweringError> {
        let module = self.module;
        let root = self.output_root();
        // This prefix is shared by all importing planners. No layout/adapter work
        // may enqueue a callable until every initializer has its reserved index.
        for item in module.headers().statics {
            self.check()?;
            let span = module
                .declaration_span(Item::Static(item.id))
                .expect("admitted static span");
            if self.static_slots.len() >= u16::MAX as usize {
                return Err(MirLoweringError::diagnostic(limit_diagnostic(
                    "module slots",
                    u16::MAX as usize,
                    span,
                )));
            }
            let declaration = root.child(
                DefinitionKind::Function,
                &format!("$static_init_{}", item.name),
                0,
            )?;
            let key = InstanceKey {
                declaration,
                arguments: Vec::new(),
            };
            let id = InstanceId::new(self.instances.len());
            self.keys.insert(key.clone(), id);
            self.instances.push(Instance {
                classification: InstanceClassification::StaticInitializer(
                    static_contract(module, item.id).declaration,
                ),
                callable: None,
                resume: false,
                origin: self.owner_identity().clone(),
                id,
                body: InstanceBody::Static(item.id),
                key,
                substitution: Default::default(),
                closure: None,
                protocol: None,
            });
            self.static_slots.push(StaticDescriptor {
                contract: static_contract(module, item.id),
                initializer: id,
            });
        }
        for item in module.headers().statics {
            self.record_layout_root(
                &module.environment().signatures().statics()[&item.id],
                &Default::default(),
                module
                    .declaration_span(Item::Static(item.id))
                    .expect("admitted static span"),
            )?;
        }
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
        let initializer = supplier
            .headers()
            .statics
            .iter()
            .position(|item| item.id == id)
            .ok_or(MirLoweringError::MissingBinding("static initializer index"))?;
        let contract = static_contract(supplier, id);
        let span = supplier
            .declaration_span(Item::Static(id))
            .expect("admitted static span");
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
        self.static_slots.push(StaticDescriptor {
            contract,
            initializer: InstanceId::new(initializer),
        });
        Ok(slot)
    }
}
