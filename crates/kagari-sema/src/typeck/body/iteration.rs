//! Select both ordinary applications of a checked iteration expression.

use crate::typeck::{BodyTypeEnv, body::BodyChecker, table::ResolvedIteration};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::ids::ExprId;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_iteration(
        &mut self,
        expr: ExprId,
        receiver: &Ty,
        env: &BodyTypeEnv,
    ) -> Option<Ty> {
        let (into_interface, cursor, item) =
            self.iteration_method(expr, receiver, Protocol::Iterable, env)?;
        let iterator = self.normalize_applied_type(&cursor, env, expr);
        let (next_interface, _, pulled) =
            self.iteration_method(expr, &iterator, Protocol::Iterator, env)?;
        if pulled != item {
            return None;
        }
        self.type_table.insert_iteration(
            expr,
            ResolvedIteration {
                into_interface,
                iterator,
                next_interface,
                item: item.clone(),
            },
        );
        Some(item)
    }

    // Infer each Item independently. An unbound I: Iterator can supply
    // I::Item itself, and a forwarding impl can select C::Iter::Item.
    fn iteration_method(
        &mut self,
        expr: ExprId,
        receiver: &Ty,
        role: Protocol,
        env: &BodyTypeEnv,
    ) -> Option<(NominalTy, Ty, Ty)> {
        let (mut interface, result) =
            self.select_operator(receiver, self.aggregates.language_trait(role)?, env)?;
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
                Ty::new(TyKind::Projection {
                    receiver: Box::new(receiver.clone()),
                    interface: Box::new(interface.clone()),
                    member: member.clone(),
                    arguments: vec![],
                })
            });
        let item = self.normalize_applied_type(&item, env, expr);
        interface.associated_types.insert(member, item.clone());
        Some((interface, result, item))
    }
}
