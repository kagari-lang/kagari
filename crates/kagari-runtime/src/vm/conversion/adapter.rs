//! A collection conversion crosses the script boundary once per direction.

use std::sync::Arc;

use kagari_types::ty::Ty;

use crate::{
    code::{NamedEntry, entry::CollectionCodec},
    native::binding::NativeFault,
    vm::{Argument, Fault, TypedRoot, Value},
};

use super::{
    ConversionAncestor, ConversionValue,
    element::{Read, Write},
    types::Conversion,
};

impl CollectionCodec {
    pub(super) fn construct<T: Write>(
        &self,
        value: T,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        let entries = value.write(scope, depth + 1)?;
        entries.check(&self.entries)?;
        let root = scope.call_collection(&self.from_entries, entries.root()?, &self.collection)?;
        Ok(ConversionValue::from_root(root))
    }

    pub(super) fn export<T: Read>(
        &self,
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<T, Fault> {
        scope.node(depth)?;
        // The exported array consumes a node even when it is empty. Reject
        // a known limit violation before the exporter can produce effects.
        scope.check_count(1, depth + 1)?;
        value.check(&self.collection)?;
        let ConversionValue::Ref(root, parent) = value else {
            return Err(Fault::InvalidAggregateLayout);
        };
        scope.check_ancestry(&root, parent.as_deref())?;
        let entries = scope.call_collection(&self.to_entries, &root, &self.entries)?;
        let ancestry = Arc::new(ConversionAncestor { root, parent });
        T::read(
            ConversionValue::Ref(entries, Some(ancestry)),
            scope,
            depth + 1,
        )
    }
}

impl Conversion<'_, '_> {
    /// Both the packed array and the declared collection use the reference
    /// bank. No payload borrow or string view lives across the nested call.
    fn call_collection(
        &mut self,
        entry: &NamedEntry,
        input: &TypedRoot,
        expected: &Ty,
    ) -> Result<TypedRoot, Fault> {
        self.execution.check_cancel()?;
        let value = self
            .execution
            .reenter_export(entry, &[Argument::Ref(input)])
            .map_err(NativeFault::into_fault)?;
        // A normal script return roots the result but is not a cancellation
        // point. Observe termination before resuming the outer conversion.
        self.execution.check_cancel()?;
        match value {
            Value::Ref(root) if root.ty() == expected => Ok(root),
            _ => Err(Fault::InvalidAggregateLayout),
        }
    }
}
