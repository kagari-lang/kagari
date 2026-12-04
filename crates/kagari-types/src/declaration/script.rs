//! Ordinary expression bodies supplied by structured declaration producers.
use crate::declaration::verify::{Parameters, type_valid};
use crate::ty::{
    NominalTy, Ty,
    substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
};
use kagari_common::{
    cancellation::CancellationToken,
    identifier::is_identifier,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

/// A tail expression in a Script definition. Calls carry explicit argument
/// expressions; no implementation selector or default expansion is involved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptExpr {
    Name(String),
    Definition(DefinitionId),
    /// `<receiver as interface>::member`, only as the callee of an ordinary call.
    /// `member` identifies the trait declaration's method, not an implementation.
    TraitMethod {
        receiver: Ty,
        interface: NominalTy,
        member: DefinitionId,
    },
    Call {
        callee: Box<ScriptExpr>,
        type_arguments: Vec<Ty>,
        arguments: Vec<ScriptExpr>,
    },
}

impl DefinitionReferences for ScriptExpr {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.validate_shape(cancel)?;
        let mut pending = vec![self];
        while let Some(expression) = pending.pop() {
            check_cancel(cancel)?;
            match expression {
                Self::Name(_) => {}
                Self::Definition(id) => visit(id)?,
                Self::TraitMethod {
                    receiver,
                    interface,
                    member,
                } => {
                    receiver.visit_definition_ids(visit, cancel)?;
                    interface.visit_definition_ids(visit, cancel)?;
                    visit(member)?;
                }
                Self::Call {
                    callee,
                    type_arguments,
                    arguments,
                } => {
                    for ty in type_arguments {
                        ty.visit_definition_ids(visit, cancel)?;
                    }
                    pending.push(callee);
                    pending.extend(arguments);
                }
            }
        }
        Ok(())
    }
}

impl ScriptExpr {
    /// Validate expression depth and total shape before recursive consumers run.
    pub fn validate_shape(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.walk(cancel, |_| Ok(()))
    }

    pub(super) fn validate_types(
        &self,
        params: &Parameters,
        self_owner: Option<&DefinitionId>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let valid = |ty: &Ty| ty.within_wire_limits() && type_valid(ty, params, self_owner, cancel);
        self.walk(cancel, |expr| {
            let ok = match expr {
                Self::TraitMethod {
                    receiver,
                    interface,
                    member,
                } => {
                    member.kind() == Some(DefinitionKind::Method)
                        && member.occurrence() == Some(0)
                        && member.parent() == Some(&interface.declaration)
                        && valid(receiver)
                        && valid(&Ty::Trait(interface.clone()))
                }
                Self::Call { type_arguments, .. } => type_arguments.iter().all(valid),
                _ => true,
            };
            ok.then_some(())
                .ok_or(DefinitionReferenceError::InvalidContract)
        })
    }

    fn walk(
        &self,
        cancel: &CancellationToken,
        mut check: impl FnMut(&Self) -> Result<(), DefinitionReferenceError>,
    ) -> Result<(), DefinitionReferenceError> {
        let mut pending = vec![(self, 0, false)];
        let mut nodes = 0usize;
        while let Some((expression, depth, is_callee)) = pending.pop() {
            check_cancel(cancel)?;
            nodes += 1;
            if depth > MAX_TYPE_DEPTH || nodes > MAX_TYPE_NODES {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            match expression {
                Self::TraitMethod {
                    receiver,
                    interface,
                    ..
                } if !is_callee
                    || !receiver.within_wire_limits()
                    || !interface.within_wire_limits(cancel) =>
                {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                Self::Name(name) if name != "self" && !is_identifier(name) => {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                Self::Call {
                    callee,
                    type_arguments,
                    arguments,
                } => {
                    if type_arguments.len() > MAX_TYPE_NODES || arguments.len() > MAX_TYPE_NODES {
                        return Err(DefinitionReferenceError::InvalidContract);
                    }
                    pending.push((callee, depth + 1, true));
                    pending.extend(
                        arguments
                            .iter()
                            .map(|argument| (argument, depth + 1, false)),
                    );
                }
                _ => {}
            }
            check(expression)?;
        }
        Ok(())
    }
}
