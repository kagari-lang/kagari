use crate::declarations::callable::CallableImplementation;
use crate::{
    exec_types::proofs::{Budget, ProofCatalog, implementation::Implementation},
    protocol_exec::primitive as intrinsic,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    language::{
        Protocol,
        conversion::{is_library_forwarding_trait, library_forwarding_header_valid},
    },
    ownership::trait_impl_orphan_error,
    ty::{Ty, TyKind, substitution::TypeTransformError},
};

impl ProofCatalog<'_> {
    pub fn overrides_valid(&self, cancel: &CancellationToken) -> Result<bool, TypeTransformError> {
        let budget = Budget::new(cancel);

        for table in self.implementations.iter() {
            budget.step(0)?;
            if !self.table_override_valid(table, &budget)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn iteration_conflict(
        &self,
        kind: Protocol,
        receiver: &Ty,
        budget: &Budget<'_>,
    ) -> Result<bool, TypeTransformError> {
        let other = if kind == Protocol::Iterator {
            Protocol::Iterable
        } else {
            Protocol::Iterator
        };
        for table in self.implementations.iter() {
            budget.step(0)?;
            if let Some(applied) = table.interface()
                && Protocol::from_definition(&applied.declaration) == Some(other)
                && overlapping(table.receiver(), receiver)
            {
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn table_override_valid(
        &self,
        table: &Implementation<'_>,
        budget: &Budget<'_>,
    ) -> Result<bool, TypeTransformError> {
        let Some(interface) = table.interface() else {
            return Ok(false);
        };
        let Some(declaration) = table.declaration() else {
            return Ok(false);
        };
        if trait_impl_orphan_error(
            declaration.module(),
            &interface.declaration,
            table.receiver(),
            &interface.arguments,
        )
        .is_some()
        {
            return Ok(false);
        }
        if is_library_forwarding_trait(&interface.declaration) {
            let [method] = table.methods() else {
                return Ok(false);
            };
            let name = if interface.associated_types.is_empty() {
                "into"
            } else {
                "try_into"
            };
            return Ok(method.signature.name == name
                && method.implementation == CallableImplementation::Script
                && library_forwarding_header_valid(
                    declaration,
                    table.parameters(),
                    table.receiver(),
                    interface,
                    table.bounds(),
                ));
        }
        let kind = Protocol::from_definition(&interface.declaration);
        if kind == Some(Protocol::From)
            && interface.arguments.first().is_some_and(|input| {
                input == table.receiver()
                    || match (input.kind(), table.receiver().kind()) {
                        (TyKind::Parameter(_), _) => {
                            !occurs_in_constructor(input, table.receiver())
                        }
                        (_, TyKind::Parameter(_)) => {
                            !occurs_in_constructor(table.receiver(), input)
                        }
                        _ => overlapping(input, table.receiver()),
                    }
            })
        {
            return Ok(false);
        }

        let Some(kind) = kind else {
            return Ok(true);
        };
        if kind.iteration() && self.iteration_conflict(kind, table.receiver(), budget)? {
            return Ok(false);
        }
        if !kind.host_implementable() && matches!((table.receiver()).kind(), TyKind::Host(_))
            || kind != Protocol::From && matches!((table.receiver()).kind(), TyKind::Parameter(_))
            || matches!(kind, Protocol::Debug | Protocol::Display)
                && matches!((table.receiver()).kind(), TyKind::Builtin(_))
        {
            return Ok(false);
        }
        if !kind.equality_protocol() {
            return Ok(true);
        }
        for required in [Protocol::PartialEq, Protocol::Eq] {
            if kind == Protocol::PartialEq || kind == Protocol::Eq && required == Protocol::Eq {
                continue;
            }
            // All nested checks share the override audit's work/cancellation budget.
            if self.explicit(
                &intrinsic::applied(required, vec![])?,
                table.receiver(),
                table.bounds(),
                &mut Default::default(),
                budget,
                0,
            )? != 1
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn overlapping(left: &Ty, right: &Ty) -> bool {
    if left == right {
        return true;
    }
    if left.is_concrete() && right.is_concrete() {
        return false;
    }
    match (left.kind(), right.kind()) {
        (TyKind::Struct(left), TyKind::Struct(right))
        | (TyKind::NativeObject(left), TyKind::NativeObject(right))
        | (TyKind::Enum(left), TyKind::Enum(right)) => left.declaration == right.declaration,

        (TyKind::Tuple(left), TyKind::Tuple(right)) => left.len() == right.len(),
        (TyKind::Function { params: left, .. }, TyKind::Function { params: right, .. }) => {
            left.len() == right.len()
        }
        (TyKind::Range(_, left), TyKind::Range(_, right)) => left == right,
        (TyKind::Array(_), TyKind::Array(_)) => true,
        _ => false,
    }
}

fn occurs_in_constructor(parameter: &Ty, ty: &Ty) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if ty == parameter {
            return true;
        }
        match ty.kind() {
            TyKind::Struct(n) | TyKind::NativeObject(n) | TyKind::Enum(n) => {
                pending.extend(&n.arguments)
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            _ => {}
        }
    }
    false
}
