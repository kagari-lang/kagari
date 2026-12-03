use crate::{
    error::RuntimeError,
    native::{
        binding::NativeResult,
        methods::{InherentMember, receiver::AppliedReceiver},
    },
};
use kagari_common::identity::{
    DefinitionKind, definition::DefinitionId as DeclarationName, table::DefinitionId,
};
use kagari_contract::types::PublicItem;
use kagari_types::ty::matching::match_receiver;

impl AppliedReceiver {
    pub(crate) fn method(&self, name: &str) -> NativeResult<InherentMember> {
        self.find_member(|candidate, _| candidate == name)
    }

    pub(crate) fn method_declaration(
        &self,
        declaration: &DeclarationName,
    ) -> NativeResult<InherentMember> {
        let declaration = self
            .owner()
            .definitions()
            .lookup(declaration)
            .ok_or_else(|| RuntimeError::module_validation("unknown public inherent member"))?;
        self.find_member(|_, candidate| candidate == declaration)
    }

    fn find_member(
        &self,
        matches: impl Fn(&str, DefinitionId) -> bool,
    ) -> NativeResult<InherentMember> {
        let mut found = None;
        for owner in self.owner().members() {
            for item in &owner.bytecode.public_items {
                let PublicItem::InherentTable(table) = item else {
                    continue;
                };
                let canonical = owner
                    .identity_admission()
                    .runtime(table.as_ref(), &Default::default())?;
                if match_receiver(
                    &canonical.generic_params,
                    &canonical.for_type,
                    self.type_argument().ty(),
                    &Default::default(),
                )
                .map_err(|_| RuntimeError::module_validation("inherent receiver template"))?
                .is_none()
                {
                    continue;
                }
                for method in &table.methods {
                    let declaration = owner
                        .definitions()
                        .lookup_child(table.declaration, DefinitionKind::Method, &method.name, 0)
                        .ok_or_else(|| {
                            RuntimeError::module_validation("missing inherent member identity")
                        })?;
                    if !matches(&method.name, declaration) {
                        continue;
                    }
                    if found.is_some() {
                        return Err(RuntimeError::module_validation("ambiguous inherent member"));
                    }
                    found = Some(InherentMember {
                        applied: self.clone(),
                        declaration,
                        receiver: table.for_type.clone(),
                        parameters: table.generic_params.clone(),
                        method_arity: method.generic_params.len(),
                        has_receiver: method
                            .params
                            .first()
                            .is_some_and(|param| param.name == "self"),
                    });
                }
            }
        }
        found.ok_or_else(|| RuntimeError::module_validation("unknown public inherent member"))
    }
}
