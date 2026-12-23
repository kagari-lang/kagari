//! Format only direct members. Their selected methods own nested formatting.

use super::DerivedCase;
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Lowered,
    },
    state::FunctionLowerer,
};
use kagari_base::identity::references::DefinitionReferenceError;
use kagari_mir::instruction::{Constant, MirValue, ValueBuffer};
use kagari_sema::language::semantics::ProtocolSemantics;
use kagari_types::{language::Protocol, scalar::BuiltinType};
use std::mem;

impl FunctionLowerer<'_, '_> {
    pub(super) fn derived_debug(&mut self, case: &DerivedCase<'_>, receiver: MirValue) -> Lowered {
        let mut literal = case
            .owner
            .declaration
            .name()
            .ok_or(MirLoweringError::MissingBinding("derived type name"))?
            .to_owned();
        let named = if let Some(variant) = case.variant {
            literal.push_str("::");
            literal.push_str(&variant.name);
            variant.shape.labels().is_some()
        } else {
            true
        };
        if case.members.is_empty() {
            if named {
                literal.push_str(" {}");
            }
            return Ok(Normal(
                self.lower_constant(Constant::Str(literal), BuiltinType::String)?,
            ));
        }

        let interface = Protocol::Debug
            .nominal(self.planner.catalog)
            .ok_or(MirLoweringError::MissingBinding("Debug protocol"))?;
        let method = self.protocol_method(Protocol::Debug, 0)?;
        // One literal and one call result per member, followed by the closing delimiter.
        let count = case
            .len()
            .checked_mul(2)
            .and_then(|n| n.checked_add(1))
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        let mut parts = ValueBuffer::new();
        parts
            .try_reserve_exact(count)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        literal.push_str(if named { " { " } else { "(" });
        let Normal(()) = case.for_each(self, [receiver], |this, ty, label, values| {
            let text = this
                .lower_applied_operator(interface.clone(), ty.clone(), &method, &values)?
                .required("Debug result")?;
            if !parts.is_empty() {
                literal.push_str(", ");
            }
            if let Some(label) = label {
                literal.push_str(label);
                literal.push_str(": ");
            }
            parts.push(
                this.lower_constant(Constant::Str(mem::take(&mut literal)), BuiltinType::String)?,
            );
            parts.push(text);
            Ok(())
        })?
        else {
            return Ok(Diverged);
        };
        let closing = if named { " }" } else { ")" };
        parts.push(self.lower_constant(Constant::Str(closing.into()), BuiltinType::String)?);
        Ok(Normal(self.join_string_parts(parts)?))
    }
}
