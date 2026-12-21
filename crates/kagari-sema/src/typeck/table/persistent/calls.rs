//! Checked selections use symbolic identities. Only receiver references
//! index current expressions and every index is rebound before use.

use super::{
    MAX_ARGUMENTS, arguments,
    dictionary::{Decoder, Encoder, Name, Type},
    project,
};
use crate::{
    callable::AppliedCallSignature,
    semantic::body_slots::BodyNode,
    typeck::table::{
        CallTarget, StoredCall,
        propagation::{Propagation, ResolvedPropagation},
    },
};
use kagari_hir::hir::ids::ExprId;
use kagari_types::ty::NominalTy;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
enum Target {
    Local(Name),
    Imported(Name),
    Trait {
        method: Name,
        interface: Name,
        #[serde(deserialize_with = "arguments")]
        arguments: Vec<Type>,
        #[serde(deserialize_with = "arguments")]
        associated: Vec<(Name, Type)>,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Call {
    target: Target,
    receiver: Option<u16>,
    #[serde(deserialize_with = "arguments")]
    arguments: Vec<Type>,
    #[serde(deserialize_with = "arguments")]
    params: Vec<Type>,
    result: Type,
}

impl Call {
    pub(super) fn capture(call: &StoredCall, out: &mut Encoder) -> Option<Self> {
        let signature = call.signature.as_ref()?;
        let target = match &call.target {
            CallTarget::Function(id) => Target::Local(out.name(id)?),
            CallTarget::SourceFunction(id) => Target::Imported(out.name(id)?),
            CallTarget::TraitMethod { method, interface }
                if interface.associated_types.len() <= MAX_ARGUMENTS =>
            {
                Target::Trait {
                    method: out.name(method)?,
                    interface: out.name(&interface.declaration)?,
                    arguments: out.types(&interface.arguments)?,
                    associated: interface
                        .associated_types
                        .iter()
                        .map(|(id, ty)| Some((out.name(id)?, out.ty(ty)?)))
                        .collect::<Option<_>>()?,
                }
            }
            _ => return None,
        };
        Some(Self {
            target,
            receiver: project(call.receiver, |index| index.index().try_into().ok())?,
            arguments: out.types(&call.type_arguments)?,
            params: out.types(&signature.params)?,
            result: out.ty(&signature.return_type)?,
        })
    }

    pub(super) fn bind(&self, input: &Decoder, sites: &[ExprId]) -> Option<StoredCall> {
        let target = match &self.target {
            Target::Local(name) => CallTarget::Function(input.name(*name)?),
            Target::Imported(name) => CallTarget::SourceFunction(input.name(*name)?),
            Target::Trait {
                method,
                interface,
                arguments,
                associated,
            } => CallTarget::TraitMethod {
                method: input.name(*method)?,
                interface: NominalTy {
                    declaration: input.name(*interface)?,
                    arguments: input.types(arguments)?,
                    associated_types: associated
                        .iter()
                        .map(|(id, ty)| Some((input.name(*id)?, input.ty(*ty)?)))
                        .collect::<Option<_>>()?,
                },
            },
        };
        Some(StoredCall {
            target,
            receiver: project(self.receiver, |slot| {
                Some(sites.get(slot as usize)?.relative())
            })?,
            type_arguments: input.types(&self.arguments)?,
            signature: Some(AppliedCallSignature {
                params: input.types(&self.params)?,
                return_type: input.ty(self.result)?,
            }),
        })
    }
}

// The built-in routes below need no additional conversion or protocol
// calls. Such calls require their own complete records before reuse.
#[derive(Serialize, Deserialize)]
enum Exit {
    Input,
    None,
    Err,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Branch {
    exit: Exit,
    output: Type,
    success: Name,
    failure: Name,
}

impl Branch {
    pub(super) fn capture(
        facts: &ResolvedPropagation<StoredCall>,
        out: &mut Encoder,
    ) -> Option<Self> {
        Some(Self {
            exit: match facts.route {
                Propagation::ReturnInput => Exit::Input,
                Propagation::MakeNone => Exit::None,
                Propagation::MakeErr { conversion: None } => Exit::Err,
                _ => return None,
            },
            output: out.ty(&facts.return_type)?,
            success: out.name(&facts.success_variant)?,
            failure: out.name(&facts.failure_variant)?,
        })
    }

    pub(super) fn bind(&self, input: &Decoder) -> Option<ResolvedPropagation<StoredCall>> {
        Some(ResolvedPropagation {
            route: match self.exit {
                Exit::Input => Propagation::ReturnInput,
                Exit::None => Propagation::MakeNone,
                Exit::Err => Propagation::MakeErr { conversion: None },
            },
            return_type: input.ty(self.output)?,
            success_variant: input.name(self.success)?,
            failure_variant: input.name(self.failure)?,
        })
    }
}
