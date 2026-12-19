//! Checked operations supplied by a generic caller, independent of native binding.
use crate::call_contracts::construction::evidence::{ConstructionSelection, ConstructionWitness};
use kagari_types::{language::operation::NativeCallableRequirement, ty::TyKind};

/// Does a bound member need a fixed target? A checked interface copy or
/// upcast already supplies its own slots. Separate impls for that interface
/// type still need concrete selections. Both inputs must come from the same
/// applied bounds. This classification does not prove either input.
pub fn needs_fixed_target(
    required: &NativeCallableRequirement,
    constructions: &[ConstructionWitness],
) -> bool {
    if !matches!(required.receiver.kind(), TyKind::Trait(_)) || !required.arguments.is_empty() {
        return true;
    }
    !constructions.iter().any(|view| {
        matches!(view.selection, ConstructionSelection::Interface)
            && view.requirement.receiver == required.receiver
            && view.requirement.interface.satisfies(&required.interface)
            && required.member.parent() == Some(&view.requirement.interface.declaration)
    })
}
