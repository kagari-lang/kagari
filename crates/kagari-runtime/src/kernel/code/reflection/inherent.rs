//! Resolve public inherent members and require their admitted applications.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{TypeDefKind, callable::CallableImplementation},
    exec_types::{ConcreteFunctionIdentity, PublicItem},
};
use kagari_types::ty::{Ty, TyKind, matching::match_receiver};

use crate::kernel::code::{NamedEntry, NativeMemberEntry, StagedProgram};

struct Member {
    identity: ConcreteFunctionIdentity,
    has_receiver: bool,
    implementation: CallableImplementation,
}

impl StagedProgram {
    pub(in crate::kernel) fn bind_inherent(
        &self,
        receiver: &Ty,
        name: &str,
        arguments: &[Ty],
    ) -> Option<(NamedEntry, bool)> {
        let member =
            self.inherent_application(receiver, arguments, |_, candidate| candidate == name)?;
        if !matches!(member.implementation, CallableImplementation::Script) {
            return None;
        }
        Some((self.bind_named(&member.identity)?, member.has_receiver))
    }

    pub(in crate::kernel) fn bind_native_inherent(
        &self,
        receiver: &Ty,
        importer: &ModuleIdentity,
        arguments: &[Ty],
        selects: impl Fn(&DefinitionId, &str) -> bool,
    ) -> Option<(NativeMemberEntry, bool)> {
        let TyKind::NativeObject(nominal) = receiver.kind() else {
            return None;
        };
        let ty = &nominal.declaration;
        let contract = self.reload.facts.module_contract(ty.module())?;
        if !contract.public_items.iter().any(|item| {
            matches!(
                item,
                PublicItem::Type(record) if matches!(record.kind, TypeDefKind::NativeStorage(_))
                    && ty.name() == Some(record.name.as_str())
            )
        }) {
            return None;
        }
        let member = self.inherent_application(receiver, arguments, selects)?;
        if !matches!(member.implementation, CallableImplementation::Native(_)) {
            return None;
        }
        let slot = self
            .reload
            .native_slots
            .retained_member(importer, &member.identity)?;
        Some((
            NativeMemberEntry {
                lineage: self.image.code.lineage_id(),
                slot,
            },
            member.has_receiver,
        ))
    }

    fn inherent_application(
        &self,
        receiver: &Ty,
        arguments: &[Ty],
        selects: impl Fn(&DefinitionId, &str) -> bool,
    ) -> Option<Member> {
        let (TyKind::Struct(nominal) | TyKind::NativeObject(nominal)) = receiver.kind() else {
            return None;
        };
        let cancel = CancellationToken::default();
        let contract = self
            .reload
            .facts
            .module_contract(nominal.declaration.module())?;
        let mut resolved = None;
        for item in &contract.public_items {
            let PublicItem::InherentTable(table) = item else {
                continue;
            };
            let Some(bindings) =
                match_receiver(&table.generic_params, &table.for_type, receiver, &cancel).ok()?
            else {
                continue;
            };
            for method in &table.methods {
                let name = &method.signature.name;
                let declaration = table
                    .declaration
                    .child(DefinitionKind::Method, name, 0)
                    .ok()?;
                if !selects(&declaration, name) {
                    continue;
                }
                if resolved.is_some() || method.signature.generic_params.len() != arguments.len() {
                    return None;
                }
                let mut applied = table
                    .generic_params
                    .iter()
                    .map(|parameter| bindings.apply(&Ty::parameter(parameter.clone()), &cancel))
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                applied.extend_from_slice(arguments);
                if !applied
                    .iter()
                    .all(|ty| ty.is_concrete() && ty.within_wire_limits())
                {
                    return None;
                }
                let has_receiver = method
                    .signature
                    .params
                    .first()
                    .is_some_and(|parameter| parameter.name == "self");
                resolved = Some(Member {
                    identity: ConcreteFunctionIdentity {
                        declaration,
                        arguments: applied,
                        generated: None,
                    },
                    has_receiver,
                    implementation: method.implementation.clone(),
                });
            }
        }
        resolved
    }
}
