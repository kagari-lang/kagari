//! Resolve type occurrences in a retained structured Script body without checking calls or values.

use crate::{
    declarations::Declarations,
    hir::{
        expr::ExprKind,
        ids::{BodyOwner, HirOwner},
        item::Module,
        origin::NodeOrigin,
        ty::TypeKind,
    },
    typeck::{
        ModuleSignatures,
        check::function_type_context,
        state::TypeCheckState,
        ty::{display_type, resolve_type_in},
    },
};
use kagari_common::cancellation::{CancellationToken, Cancelled};
use kagari_source::diagnostic::DiagnosticKind;

pub(crate) fn first_invalid_script_type(
    module: &Module,
    declarations: &Declarations,
    signatures: &ModuleSignatures,
    cancel: &CancellationToken,
) -> Result<Option<DiagnosticKind>, Cancelled> {
    let mut state = None;
    for (id, expr) in module.nodes.expressions() {
        cancel.check()?;
        let (HirOwner::Body(BodyOwner::Function(function)), NodeOrigin::Structured { .. }) =
            (id.owner(), expr.origin)
        else {
            continue;
        };
        let qualified;
        let references = match &expr.kind {
            ExprKind::Call {
                type_args: Some(arguments),
                ..
            } => arguments.as_slice(),
            ExprKind::Name {
                explicit_type: Some(qualification),
                ..
            } => {
                // The outer projection identifies a method, not an associated type.
                let TypeKind::Projection {
                    receiver,
                    trait_ref,
                    ..
                } = &module.type_ref(*qualification).kind
                else {
                    continue;
                };
                qualified = [*receiver, *trait_ref];
                &qualified
            }
            _ => continue,
        };
        let context =
            function_type_context(module, &module.functions[function.index()], declarations);
        let state = state
            .get_or_insert_with(|| TypeCheckState::from_facts(signatures.type_table().clone()));
        for &reference in references {
            let ty = resolve_type_in(module, reference, context, state, cancel);
            cancel.check()?;
            if ty.is_unresolved() {
                return Ok(Some(DiagnosticKind::UnknownTypeAnnotation {
                    type_name: display_type(module, reference),
                }));
            }
        }
    }
    cancel.check()?;
    Ok(None)
}
