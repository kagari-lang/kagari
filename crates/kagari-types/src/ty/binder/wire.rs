//! Portable binder records; every identity is a reference into one file table.
use crate::ty::{
    binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    identity::IdentityTransformError,
    substitution::TypeTransformError,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::check_cancel,
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Owner {
    Authored(PortableDefinitionRef),
    Tuple {
        module_root: PortableDefinitionRef,
        protocol: TupleProtocol,
        arity: u32,
        role: Role,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Role {
    Helper,
    Table,
    Wrapper(PortableDefinitionRef),
}

/// File-local encoding of an authored declaration or generated tuple binder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BinderOwnerRecord(Owner);

impl BinderOwnerRecord {
    /// Encode a bounded owner using the file's canonical definition table.
    pub fn encode(
        owner: &BinderOwner,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, IdentityTransformError> {
        check_cancel(cancel)?;
        owner.validate()?;
        Ok(Self(match owner {
            BinderOwner::Authored(id) => Owner::Authored(encoding.reference(id)?),
            BinderOwner::Tuple(tuple) => {
                let root = DefinitionId::root(tuple.module.clone())
                    .map_err(|_| TypeTransformError::LimitExceeded)?;
                Owner::Tuple {
                    module_root: encoding.reference(&root)?,
                    protocol: tuple.protocol,
                    arity: tuple.arity,
                    role: match &tuple.role {
                        TupleBinderRole::Helper => Role::Helper,
                        TupleBinderRole::Table => Role::Table,
                        TupleBinderRole::Wrapper(member) => {
                            Role::Wrapper(encoding.reference(member)?)
                        }
                    },
                }
            }
        }))
    }

    /// Resolve and validate the owner shape without granting declaration membership.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<BinderOwner, IdentityTransformError> {
        check_cancel(cancel)?;
        let owner = match self.0 {
            Owner::Authored(id) => BinderOwner::Authored(decoding.resolve(id)?),
            Owner::Tuple {
                module_root,
                protocol,
                arity,
                role,
            } => {
                let root = decoding.resolve(module_root)?;
                if !root.is_root() {
                    return Err(TypeTransformError::InvalidContract.into());
                }
                BinderOwner::Tuple(Box::new(TupleBinder {
                    module: root.module().clone(),
                    protocol,
                    arity,
                    role: match role {
                        Role::Helper => TupleBinderRole::Helper,
                        Role::Table => TupleBinderRole::Table,
                        Role::Wrapper(member) => {
                            TupleBinderRole::Wrapper(decoding.resolve(member)?)
                        }
                    },
                }))
            }
        };
        owner.validate()?;
        Ok(owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        declaration::wire::signature::GenericParamRecord, decode_limits::MAX_NESTED_RECORDS,
        language::Protocol, ty::GenericParam,
    };
    use kagari_common::identity::{
        DefinitionKind, ModuleIdentity,
        references::{DefinitionReferenceError, DefinitionReferences},
        wire::PortableDefinitionTable,
    };

    #[test]
    fn generic_param_record_preserves_table_binders_and_rejects_out_of_scope_positions() {
        let module = ModuleIdentity::single_file("table.kgr");
        let arity = MAX_NESTED_RECORDS as u32;
        let mut parameter = GenericParam {
            owner: BinderOwner::Tuple(Box::new(TupleBinder {
                module: module.clone(),
                protocol: TupleProtocol::Eq,
                arity,
                role: TupleBinderRole::Table,
            })),
            position: arity as usize - 1,
        };
        let cancel = CancellationToken::default();
        let mut references = Vec::new();
        parameter
            .visit_definition_ids(
                &mut |id| {
                    references.push(id.clone());
                    Ok(())
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(parameter.owner.authored(), None);
        assert_eq!(parameter.owner.module(), &module);
        assert_eq!(references, [DefinitionId::root(module).unwrap()]);
        let encoding = PortableDefinitionTable::encode(&references).unwrap();
        let decoding = encoding.table.decode().unwrap();
        let record = GenericParamRecord::encode(&parameter, &encoding, &cancel).unwrap();
        assert_eq!(record.decode(&decoding, &cancel).unwrap(), parameter);
        parameter.position += 1;
        assert!(!parameter.as_type().within_wire_limits());
        assert!(matches!(
            GenericParamRecord::encode(&parameter, &encoding, &cancel),
            Err(DefinitionReferenceError::InvalidContract)
        ));
    }

    #[test]
    fn binder_wire_rejects_wrong_root_member_or_generic_arity() {
        let root = DefinitionId::root(ModuleIdentity::single_file("output.kgr")).unwrap();
        let foreign_member = root
            .child(DefinitionKind::Trait, "PartialEq", 0)
            .unwrap()
            .child(DefinitionKind::Method, "eq", 0)
            .unwrap();
        let canonical_trait = Protocol::PartialEq.definition();
        let nonexistent_eq_member = Protocol::Eq
            .definition()
            .child(DefinitionKind::Method, "eq", 0)
            .unwrap();
        let duplicate_member = canonical_trait
            .child(DefinitionKind::Method, "eq", 1)
            .unwrap();
        let encoding = PortableDefinitionTable::encode([
            &root,
            &foreign_member,
            &nonexistent_eq_member,
            &duplicate_member,
        ])
        .unwrap();
        let decoding = encoding.table.decode().unwrap();
        let to_ref = |id: &DefinitionId| encoding.reference(id).unwrap();
        let module_root = to_ref(&root);
        let cancel = CancellationToken::default();
        let decode = |module_root, protocol, role, arity| {
            BinderOwnerRecord(Owner::Tuple {
                module_root,
                protocol,
                arity,
                role,
            })
            .decode(&decoding, &cancel)
        };
        for (module_root, protocol, role, arity) in [
            (
                to_ref(&foreign_member),
                TupleProtocol::PartialEq,
                Role::Table,
                1,
            ),
            (module_root, TupleProtocol::PartialEq, Role::Table, 0),
            (module_root, TupleProtocol::Eq, Role::Helper, 1),
            (
                module_root,
                TupleProtocol::Eq,
                Role::Wrapper(to_ref(&nonexistent_eq_member)),
                1,
            ),
            (
                module_root,
                TupleProtocol::PartialEq,
                Role::Wrapper(to_ref(&foreign_member)),
                1,
            ),
            (
                module_root,
                TupleProtocol::PartialEq,
                Role::Wrapper(to_ref(&duplicate_member)),
                1,
            ),
        ] {
            assert!(matches!(
                decode(module_root, protocol, role, arity),
                Err(IdentityTransformError::Type(
                    TypeTransformError::InvalidContract
                ))
            ));
        }
        assert!(matches!(
            decode(
                module_root,
                TupleProtocol::Hash,
                Role::Table,
                MAX_NESTED_RECORDS as u32 + 1
            ),
            Err(IdentityTransformError::Type(
                TypeTransformError::LimitExceeded
            ))
        ));
    }
}
