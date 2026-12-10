//! Plan source-local callable coercions with their actual enclosing computation.
use crate::source::lower::{
    MirLoweringError,
    instances::{CallableInstance, Instance, InstanceClassification, InstancePlanner},
};
use kagari_types::ty::{Ty, TyKind};

use kagari_exec::exec_types::{CallableAdapterKey, GeneratedEntry};

use kagari_mir::ids::InstanceId;

impl InstancePlanner<'_> {
    pub fn enqueue_callable(
        &mut self,
        parent: &Instance,
        mut body: CallableInstance,
    ) -> Result<InstanceId, MirLoweringError> {
        self.check()?;
        body.receiver = self
            .arguments(&[body.receiver], &parent.substitution, body.span)?
            .remove(0);
        let TyKind::Trait(interface) = self
            .arguments(
                &[Ty::interface(body.interface)],
                &parent.substitution,
                body.span,
            )?
            .remove(0)
            .into_kind()
        else {
            unreachable!()
        };
        body.interface = interface;
        let position = self.lexical_position(parent, body.span)?;
        let owner = parent.lower(self.catalog, self.options, body.span)?;
        let key = self.generated_key(
            GeneratedEntry::CallableAdapter(CallableAdapterKey {
                owner: owner.clone().into(),
                site: position,
                receiver: self.encode_type(&body.receiver),
                interface: self.encode_nominal(&body.interface),
            }),
            Vec::new(),
            body.span,
        )?;
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        self.charge_layout_instance(body.span)?;
        self.record_layout_root(&body.receiver, &Default::default(), body.span)?;
        let id = InstanceId::new(self.instances.len());
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::Adapter(owner),

            callable: Some(body),
            origin: parent.origin.clone(),
            id,
            body: parent.body,
            key,
            substitution: parent.substitution.clone(),
            closure: None,
            protocol: None,
        });
        Ok(id)
    }
}
