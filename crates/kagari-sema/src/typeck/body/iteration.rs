//! Select both ordinary applications of a checked iteration expression.

use crate::typeck::{
    body::{BodyChecker, relations::Relation},
    table::ResolvedIteration,
};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::ids::ExprId;
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_iteration(&mut self, expr: ExprId, receiver: &Ty) -> Option<Ty> {
        let (into_interface, cursor, item) = self.iteration_method(receiver, Protocol::Iterable)?;
        let iterator = self.semantic_type(&cursor);
        let (next_interface, _, pulled) = self.iteration_method(&iterator, Protocol::Iterator)?;
        if self.relation(&pulled, &item) != Relation::Equal {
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
    fn iteration_method(&mut self, receiver: &Ty, role: Protocol) -> Option<(NominalTy, Ty, Ty)> {
        let (mut interface, result) =
            self.select_operator(receiver, self.aggregates.language_trait(role)?)?;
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
        let item = self.semantic_type(&item);
        interface.associated_types.insert(member, item.clone());
        Some((interface, result, item))
    }
}
