//! Select Iterable/Iterator protocol facts for a checked iteration expression.
//! The recorded ResolvedIteration carries the item type and selected interfaces
//! needed by lowering without re-resolving the source loop.

use crate::typeck::{BodyTypeEnv, body::BodyChecker, table::ResolvedIteration};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::ids::ExprId;
use kagari_types::{
    language::Protocol,
    ty::{Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_iteration(
        &mut self,
        expr: ExprId,
        receiver: &Ty,
        env: &BodyTypeEnv,
    ) -> Option<Ty> {
        let (interface, iterator) = self.select_operator(
            receiver,
            self.aggregates.language_trait(Protocol::Iterable)?,
            env,
        )?;
        let member = self
            .declarations
            .member(
                &interface.declaration,
                DefinitionKind::AssociatedType,
                "Item",
                0,
            )
            .cloned()?;
        let item = interface
            .associated_types
            .get(&member)
            .cloned()
            .unwrap_or_else(|| {
                self.aggregates.normalize_type(&Ty::new(TyKind::Projection {
                    receiver: Box::new(receiver.clone()),
                    interface: Box::new(interface.clone()),
                    member,
                    arguments: vec![],
                }))
            });
        let mut next = self.aggregates.language_trait(Protocol::Iterator)?;
        next.associated_types.insert(
            self.declarations
                .member(&next.declaration, DefinitionKind::AssociatedType, "Item", 0)
                .cloned()?,
            item.clone(),
        );
        self.type_table.insert_iteration(
            expr,
            ResolvedIteration {
                into_interface: interface,
                iterator,
                next_interface: next,
                item: item.clone(),
            },
        );
        Some(item)
    }
}
